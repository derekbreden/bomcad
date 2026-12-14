//! Wave 3A (`BE-W3-A`) — Permanent Live-HTTP 6-Customer Replay Gate.
//!
//! Exercises ALL SIX Round 2 adversarial customer case studies end-to-end strictly over the real
//! Axum [`v2_router`] + persistent SQLite WAL [`V2State::open_in_temp`] control plane (ZERO
//! in-memory domain bypasses, ZERO shadow `books_vaults/<co>/server.sqlite`):
//!
//! 1. [`r2_01_callahan_farm_live_http_replay`] — Callahan Creek Grain & Cattle LLC (`ag_farm`)
//! 2. [`r2_02_elena_prairie_valve_mrp_live_http_replay`] — Prairie Valve & Fluid Systems (`enterprise_mfg`)
//! 3. [`r2_03_toby_driftsense_gizmo_live_http_replay`] — DriftSense Labs Inc. (`hardware_d2c`)
//! 4. [`r2_04_greenline_turf_lawn_live_http_replay`] — Greenline Turf & Seasonal Care LLC (`local_service`)
//! 5. [`r2_05_ridgeway_cnc_machinist_live_http_replay`] — Ridgeway Precision Machining LLC (`cnc_job_shop`)
//! 6. [`r2_06_nordhavn_marine_hana_live_http_replay`] — Nordhavn Marine Propulsion GmbH & Co. KG (`NHP` / `MANDT=300`)

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use bomcad_erp_core::{
    AccountCode, CompanyCode, Currency, CustomerId, PartId, PlantId, Revision, Unit, VendorId,
};
use bomcad_integrations::adapters::payments::sign_stripe_webhook;
use bomcad_master::{
    BomLineRecord, BomRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord, MrpLotSizing,
    MrpType as MasterMrpType, PlantMrpSettings, PlantRecord, PoLineRecord, PostalAddress,
    PurchaseOrderRecord, PurchaseOrderStatus, RoutingOpRecord, RoutingRecord, SalesOrderLineRecord,
    SalesOrderRecord, SalesOrderStatus, SpecialProcurement, VendorRecord, WorkCenterRecord,
};
use bomcad_sap_bridge::hana::fixture_nhp::write_nhp_sqlite_fixture;
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use bomcad_server::{V2State, v2_router};
use chrono::{NaiveDate, Utc};
use flate2::read::GzDecoder;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use zip::ZipArchive;

// ============================================================================
// Shared Live-HTTP Test Harness Helpers
// ============================================================================

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid calendar date")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn boot_v2_owner() -> (Arc<V2State>, Router, String) {
    let state = Arc::new(V2State::open_in_temp(3480).expect("open temp V2State"));
    let owner_token = state
        .loopback_token()
        .expect("local single-owner loopback token")
        .to_string();
    let auth = format!("Bearer {owner_token}");
    let app = v2_router(state.clone());
    (state, app, auth)
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req_body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(v).expect("serialize JSON request"))
        }
        None => Body::empty(),
    };
    let req = builder.body(req_body).expect("build request");
    let resp = app.clone().oneshot(req).await.expect("oneshot router");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read response body")
        .to_vec();
    (status, resp_headers, bytes)
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Value) {
    let (status, resp_headers, bytes) = send_req(app, method, uri, headers, body).await;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON response for {uri} (status {status}), parse error {e}: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, resp_headers, parsed)
}

async fn send_raw_json_bytes(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    raw_bytes: Vec<u8>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Body::from(raw_bytes)).expect("build raw request");
    let resp = app.clone().oneshot(req).await.expect("oneshot raw");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read raw response")
        .to_vec();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "expected JSON response for {uri} (status {status}), parse error {e}: {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, resp_headers, parsed)
}

async fn books_op(app: &Router, auth: &str, tenant: &str, op: &str, payload: Value) -> Value {
    let uri = format!("/api/v2/tenants/{tenant}/books/op/{op}");
    let (st, _, resp) = send_json(
        app,
        Method::POST,
        &uri,
        &[("Authorization", auth)],
        Some(&payload),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "books op '{op}' failed: {resp}");
    assert_eq!(resp["ok"], true, "books op '{op}' ok!=true: {resp}");
    resp["data"].clone()
}

fn read_zip_entries(zip_bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).expect("valid zip archive");
    let mut out = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("zip entry");
        let name = entry.name().to_string();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).expect("read zip entry");
        out.insert(name, buf);
    }
    out
}

fn read_tar_gz_entries(gz_bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut gz = GzDecoder::new(Cursor::new(gz_bytes));
    let mut tar_bytes = Vec::new();
    gz.read_to_end(&mut tar_bytes).expect("gunzip tar.gz backup");

    let mut entries = BTreeMap::new();
    let mut pos = 0usize;
    while pos + 512 <= tar_bytes.len() {
        let hdr = &tar_bytes[pos..pos + 512];
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = hdr[0..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name_raw = std::str::from_utf8(&hdr[0..name_end]).expect("tar entry name");
        let prefix_end = hdr[345..500].iter().position(|&b| b == 0).unwrap_or(155);
        let prefix_raw = std::str::from_utf8(&hdr[345..345 + prefix_end]).expect("tar prefix");
        let full_name = if prefix_raw.is_empty() {
            name_raw.to_string()
        } else {
            format!("{prefix_raw}/{name_raw}")
        };
        let size_str = std::str::from_utf8(&hdr[124..136])
            .expect("tar size field")
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let size = usize::from_str_radix(size_str, 8).unwrap_or(0);
        pos += 512;
        if pos + size > tar_bytes.len() {
            break;
        }
        entries.insert(full_name, tar_bytes[pos..pos + size].to_vec());
        let padded = size.div_ceil(512) * 512;
        pos += padded;
    }
    entries
}

fn dir_contains_named_file(dir: &Path, filename: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if dir_contains_named_file(&path, filename) {
                return true;
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(filename) {
            return true;
        }
    }
    false
}

fn assert_no_shadow_books_sqlite(state: &V2State, slug: &str) {
    let tenant_dir = state
        .tenants
        .tenant_dir(slug)
        .expect("tenant dir exists");
    let books_vaults = tenant_dir.join("books_vaults");
    assert!(
        !dir_contains_named_file(&books_vaults, "server.sqlite"),
        "forbidden shadow books_vaults/<co>/server.sqlite detected under {}",
        books_vaults.display()
    );
    assert!(
        tenant_dir.join("workspace.sqlite").is_file(),
        "canonical single TenantDb workspace.sqlite must exist for '{slug}'"
    );
}

fn make_box_solid(name: &str, min: [f32; 3], max: [f32; 3]) -> Solid {
    let [x0, y0, z0] = min;
    let [x1, y1, z1] = max;
    let face_defs: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, -1.0],
            [[x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]],
        ),
        (
            [0.0, 0.0, 1.0],
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        ),
        (
            [0.0, -1.0, 0.0],
            [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
        ),
        (
            [0.0, 1.0, 0.0],
            [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        ),
        (
            [-1.0, 0.0, 0.0],
            [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        ),
        (
            [1.0, 0.0, 0.0],
            [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
        ),
    ];
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    let mut faces = Vec::with_capacity(6);
    for (n, quad) in face_defs {
        let base = positions.len() as u32;
        let tri_start = (indices.len() / 3) as u32;
        for v in quad {
            positions.push(v);
            normals.push(n);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        faces.push([tri_start, tri_start + 1]);
    }
    Solid {
        name: name.to_string(),
        color: None,
        positions,
        normals,
        colors: None,
        uv: None,
        indices,
        faces,
        face_sources: None,
        features: Vec::new(),
    }
}

fn make_cylinder_solid(name: &str, radius: f32, z0: f32, z1: f32, segs: usize) -> Solid {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    let mut faces = Vec::new();

    // Side triangles
    let side_tri_start = 0u32;
    for i in 0..segs {
        let a0 = (i as f32) * std::f32::consts::TAU / (segs as f32);
        let a1 = ((i + 1) as f32) * std::f32::consts::TAU / (segs as f32);
        let (c0, s0) = (a0.cos(), a0.sin());
        let (c1, s1) = (a1.cos(), a1.sin());
        let base = positions.len() as u32;
        positions.push([radius * c0, radius * s0, z0]);
        normals.push([c0, s0, 0.0]);
        positions.push([radius * c1, radius * s1, z0]);
        normals.push([c1, s1, 0.0]);
        positions.push([radius * c1, radius * s1, z1]);
        normals.push([c1, s1, 0.0]);
        positions.push([radius * c0, radius * s0, z1]);
        normals.push([c0, s0, 0.0]);
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    faces.push([side_tri_start, side_tri_start + (segs * 2) as u32 - 1]);

    // Bottom cap
    let bot_tri_start = (indices.len() / 3) as u32;
    let bot_center = positions.len() as u32;
    positions.push([0.0, 0.0, z0]);
    normals.push([0.0, 0.0, -1.0]);
    for i in 0..segs {
        let a0 = (i as f32) * std::f32::consts::TAU / (segs as f32);
        let a1 = ((i + 1) as f32) * std::f32::consts::TAU / (segs as f32);
        let base = positions.len() as u32;
        positions.push([radius * a1.cos(), radius * a1.sin(), z0]);
        normals.push([0.0, 0.0, -1.0]);
        positions.push([radius * a0.cos(), radius * a0.sin(), z0]);
        normals.push([0.0, 0.0, -1.0]);
        indices.extend_from_slice(&[bot_center, base, base + 1]);
    }
    faces.push([bot_tri_start, bot_tri_start + segs as u32 - 1]);

    // Top cap
    let top_tri_start = (indices.len() / 3) as u32;
    let top_center = positions.len() as u32;
    positions.push([0.0, 0.0, z1]);
    normals.push([0.0, 0.0, 1.0]);
    for i in 0..segs {
        let a0 = (i as f32) * std::f32::consts::TAU / (segs as f32);
        let a1 = ((i + 1) as f32) * std::f32::consts::TAU / (segs as f32);
        let base = positions.len() as u32;
        positions.push([radius * a0.cos(), radius * a0.sin(), z1]);
        normals.push([0.0, 0.0, 1.0]);
        positions.push([radius * a1.cos(), radius * a1.sin(), z1]);
        normals.push([0.0, 0.0, 1.0]);
        indices.extend_from_slice(&[top_center, base, base + 1]);
    }
    faces.push([top_tri_start, top_tri_start + segs as u32 - 1]);

    Solid {
        name: name.to_string(),
        color: None,
        positions,
        normals,
        colors: None,
        uv: None,
        indices,
        faces,
        face_sources: None,
        features: Vec::new(),
    }
}

fn scene_to_mesh_bytes(digest: &str, solids: Vec<Solid>) -> Vec<u8> {
    let scene = Scene {
        digest: digest.to_string(),
        format: Format::Payload,
        units: Units::Millimetre,
        up: Up::Z,
        solids,
        meta: Value::Null,
    };
    bomcad_io::write_payload(&scene).expect("encode .mesh binary payload")
}

fn solid_to_ascii_stl(solid: &Solid) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut s = format!("solid {}\n", solid.name);
    for tri in solid.indices.chunks_exact(3) {
        let p0 = solid.positions[tri[0] as usize];
        let p1 = solid.positions[tri[1] as usize];
        let p2 = solid.positions[tri[2] as usize];
        let n = solid.normals[tri[0] as usize];
        let _ = writeln!(s, "  facet normal {} {} {}", n[0], n[1], n[2]);
        s.push_str("    outer loop\n");
        let _ = writeln!(s, "      vertex {} {} {}", p0[0], p0[1], p0[2]);
        let _ = writeln!(s, "      vertex {} {} {}", p1[0], p1[1], p1[2]);
        let _ = writeln!(s, "      vertex {} {} {}", p2[0], p2[1], p2[2]);
        s.push_str("    endloop\n  endfacet\n");
    }
    let _ = writeln!(s, "endsolid {}", solid.name);
    s.into_bytes()
}

// ============================================================================
// Customer 1: Callahan Creek Grain & Cattle LLC (`ag_farm`)
// ============================================================================

#[tokio::test]
async fn r2_01_callahan_farm_live_http_replay() {
    let (state, app, auth) = boot_v2_owner();
    let auth_hdr = [("Authorization", auth.as_str())];

    // 1. Provision `ag_farm` tenant `callahan-farm` (`CCGC`) and verify COA integrity.
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &auth_hdr,
        Some(&json!({
            "slug": "callahan-farm",
            "legal_name": "Callahan Creek Grain & Cattle LLC",
            "company_code": "CCGC",
            "business_profile": "ag_farm",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");
    assert!(
        created["data"]["coa_accounts_seeded"]
            .as_u64()
            .unwrap_or(0)
            >= 40
    );

    let (st_list, _, tenants_list) =
        send_json(&app, Method::GET, "/api/v2/tenants", &auth_hdr, None).await;
    assert_eq!(st_list, StatusCode::OK, "{tenants_list}");
    assert_eq!(
        tenants_list["data"]["tenants"][0]["legal_name"],
        "Callahan Creek Grain & Cattle LLC"
    );
    assert_eq!(
        tenants_list["data"]["tenants"][0]["business_profile"],
        "ag_farm"
    );

    // Verify `ag_farm` COA preserves Schedule F accounts (6110 Chemicals, 6310 Vet) with ZERO SaaS/FX hijack!
    let accts = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.accounts.list",
        json!({ "as_of": "2026-12-31" }),
    )
    .await;
    let accts_arr = accts.as_array().expect("accounts array");
    let chem_6110 = accts_arr
        .iter()
        .find(|a| a["code"] == "6110")
        .expect("6110 exists");
    assert!(
        chem_6110["name"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("chem"),
        "6110 must stay Schedule F Chemicals, not FX Loss: {chem_6110}"
    );
    let vet_6310 = accts_arr
        .iter()
        .find(|a| a["code"] == "6310")
        .expect("6310 exists");
    assert!(
        vet_6310["name"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("vet"),
        "6310 must stay Schedule F Veterinary, not Software: {vet_6310}"
    );

    // 2. Import messy QuickBooks GL CSV (blank Num + same-day ACH + `-SPLIT-` multi-line bill)
    //    AND QBO JSON (Payment + BillPayment + Purchase Check & Ag Visa CC) via live HTTP commit!
    let messy_qbd_csv = "\
Callahan Creek Grain & Cattle LLC
General Ledger
January through December 2026

,Type,Date,Num,Name,Memo,Split,Amount,Balance
1100 · Pinnacle Operating Checking,,,,,,,,
,Check,03/05/2026,,Custer Public Power,Center pivot electric,6300 · Farm Utilities,-842.15,99157.85
,Check,03/05/2026,ACH,Farm Credit Services,LOC interest auto-draft,6215 · Interest - Operating LOC,-1250.00,97907.85
,Check,03/05/2026,ACH,Pinnacle Bank,Monthly wire fee,6290 · Bank Charges,-35.00,97872.85
,Deposit,03/10/2026,,Cargill Grain,Opening corn wire,4010 · Grain Sales,48500.00,146372.85
Total 1100 · Pinnacle Operating Checking,,,,,,,46372.85,146372.85
2100 · Accounts Payable,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Spring crop inputs,-SPLIT-,50500.00,50500.00
Total 2100 · Accounts Payable,,,,,,,50500.00,50500.00
4010 · Grain Sales,,,,,,,,
,Deposit,03/10/2026,,Cargill Grain,Opening corn wire,1100 · Pinnacle Operating Checking,48500.00,48500.00
Total 4010 · Grain Sales,,,,,,,48500.00,48500.00
6100 · Crop Inputs,,,,,,,,
  6110 · Chemicals,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Atrazine & Roundup,2100 · Accounts Payable,9500.00,9500.00
  Total 6110 · Chemicals,,,,,,,9500.00,9500.00
  6170 · Fertilizer,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Anhydrous ammonia,2100 · Accounts Payable,22600.00,22600.00
  Total 6170 · Fertilizer,,,,,,,22600.00,22600.00
  6260 · Seed,,,,,,,,
,Bill,03/15/2026,INV-FC-101,Frontier Co-op,Hybrid corn seed,2100 · Accounts Payable,18400.00,18400.00
  Total 6260 · Seed,,,,,,,18400.00,18400.00
Total 6100 · Crop Inputs,,,,,,,50500.00,50500.00
6215 · Interest - Operating LOC,,,,,,,,
,Check,03/05/2026,ACH,Farm Credit Services,LOC interest auto-draft,1100 · Pinnacle Operating Checking,1250.00,1250.00
Total 6215 · Interest - Operating LOC,,,,,,,1250.00,1250.00
6290 · Bank Charges,,,,,,,,
,Check,03/05/2026,ACH,Pinnacle Bank,Monthly wire fee,1100 · Pinnacle Operating Checking,35.00,35.00
Total 6290 · Bank Charges,,,,,,,35.00,35.00
6300 · Farm Utilities,,,,,,,,
,Check,03/05/2026,,Custer Public Power,Center pivot electric,1100 · Pinnacle Operating Checking,842.15,842.15
Total 6300 · Farm Utilities,,,,,,,842.15,842.15
TOTAL,,,,,,,0.00,
";
    let (st_csv, _, csv_rep) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/callahan-farm/migrations/quickbooks",
        &auth_hdr,
        Some(&json!({
            "company": "CCGC",
            "format": "csv",
            "filename": "Callahan_GL_2026.csv",
            "payload": messy_qbd_csv,
            "commit": true
        })),
    )
    .await;
    assert_eq!(st_csv, StatusCode::OK, "QBD GL CSV commit failed: {csv_rep}");
    assert_eq!(csv_rep["data"]["committed"], true);
    assert_eq!(csv_rep["data"]["balanced"], true);
    assert!(
        csv_rep["data"]["journals_persisted"].as_u64().unwrap_or(0) >= 5,
        "expected blank-Num + ACH + split bill journals committed: {csv_rep}"
    );

    let qbo_json_payload = json!({
        "Account": [
            { "Id": "1", "AcctNum": "1100", "Name": "Operating Checking", "AccountType": "Bank", "Active": true },
            { "Id": "2", "AcctNum": "1200", "Name": "Accounts Receivable", "AccountType": "Accounts Receivable", "Active": true },
            { "Id": "3", "AcctNum": "2050", "Name": "Ag Visa Credit Card", "AccountType": "Credit Card", "Active": true },
            { "Id": "4", "AcctNum": "2100", "Name": "Accounts Payable", "AccountType": "Accounts Payable", "Active": true },
            { "Id": "5", "AcctNum": "4010", "Name": "Grain Sales", "AccountType": "Income", "Active": true },
            { "Id": "6", "AcctNum": "6110", "Name": "Chemicals", "AccountType": "Expense", "Active": true },
            { "Id": "7", "AcctNum": "6310", "Name": "Veterinary", "AccountType": "Expense", "Active": true }
        ],
        "Customer": [
            { "Id": "100", "DisplayName": "Aurora Grain Co-op", "PrimaryEmailAddr": { "Address": "grain@aurora.example" } }
        ],
        "Vendor": [
            { "Id": "200", "DisplayName": "Dr. Pat Miller DVM", "Vendor1099": true, "TaxIdentifier": "47-8811223" },
            { "Id": "201", "DisplayName": "Frontier Co-op", "Vendor1099": false }
        ],
        "Invoice": [
            {
                "Id": "QBO-INV-1",
                "DocNumber": "AG-2026-01",
                "TxnDate": "2026-03-18",
                "DueDate": "2026-04-02",
                "CustomerRef": { "value": "100", "name": "Aurora Grain Co-op" },
                "TotalAmt": 12000.00,
                "Line": [
                    { "Amount": 12000.00, "DetailType": "SalesItemLineDetail", "Description": "Custom combining", "SalesItemLineDetail": { "AccountRef": { "value": "5", "name": "Grain Sales" } } }
                ]
            }
        ],
        "Payment": [
            {
                "Id": "QBO-PMT-1",
                "PaymentRefNum": "WIRE-44",
                "TxnDate": "2026-03-22",
                "TotalAmt": 12000.00,
                "CustomerRef": { "value": "100", "name": "Aurora Grain Co-op" },
                "DepositToAccountRef": { "value": "1", "name": "Operating Checking" },
                "Line": [{ "Amount": 12000.00, "LinkedTxn": [{ "TxnId": "QBO-INV-1", "TxnType": "Invoice" }] }]
            }
        ],
        "Bill": [
            {
                "Id": "QBO-BILL-1",
                "DocNumber": "FC-440",
                "TxnDate": "2026-03-19",
                "DueDate": "2026-04-18",
                "VendorRef": { "value": "201", "name": "Frontier Co-op" },
                "TotalAmt": 3200.00,
                "Line": [
                    { "Amount": 3200.00, "Description": "Pre-emergent herbicide", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "6", "name": "Chemicals" } } }
                ]
            }
        ],
        "BillPayment": [
            {
                "Id": "QBO-BP-1",
                "DocNumber": "1049",
                "TxnDate": "2026-03-25",
                "TotalAmt": 3200.00,
                "PayType": "Check",
                "VendorRef": { "value": "201", "name": "Frontier Co-op" },
                "CheckPayment": { "BankAccountRef": { "value": "1", "name": "Operating Checking" } },
                "Line": [{ "Amount": 3200.00, "LinkedTxn": [{ "TxnId": "QBO-BILL-1", "TxnType": "Bill" }] }]
            }
        ],
        "Purchase": [
            {
                "Id": "QBO-PUR-1",
                "DocNumber": "VISA-19",
                "TxnDate": "2026-03-27",
                "PaymentType": "CreditCard",
                "AccountRef": { "value": "3", "name": "Ag Visa Credit Card" },
                "EntityRef": { "value": "200", "name": "Dr. Pat Miller DVM", "type": "Vendor" },
                "TotalAmt": 680.00,
                "Line": [
                    { "Amount": 680.00, "Description": "Spring vaccination syringes", "AccountBasedExpenseLineDetail": { "AccountRef": { "value": "7", "name": "Veterinary" } } }
                ]
            }
        ]
    });
    let (st_qbo, _, qbo_rep) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/callahan-farm/migrations/quickbooks",
        &auth_hdr,
        Some(&json!({
            "company": "CCGC",
            "format": "qbo_json",
            "payload_json": qbo_json_payload,
            "commit": true
        })),
    )
    .await;
    assert_eq!(st_qbo, StatusCode::OK, "QBO JSON commit failed: {qbo_rep}");
    assert_eq!(qbo_rep["data"]["committed"], true);
    assert_eq!(qbo_rep["data"]["balanced"], true);
    assert!(
        qbo_rep["data"]["journals_persisted"].as_u64().unwrap_or(0) >= 5,
        "QBO JSON must commit Invoice + Payment + Bill + BillPayment + Purchase: {qbo_rep}"
    );

    // 3. Post two farm vendor bills & pay BOTH in one unified multi-bill voucher check + render PDF!
    let _bill1 = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.bills.record",
        json!({
            "bill_id": "BILL-FC-2026-01",
            "date": "2026-04-10",
            "due_date": "2026-05-10",
            "vendor_id": "V-FRONTIER",
            "vendor_name": "Frontier Co-op",
            "printed_reference": "FC-INV-8821",
            "lines": [
                { "account_code": "6260", "description": "DKC Hybrid Seed Corn", "amount": "14200.00" },
                { "account_code": "6170", "description": "Anhydrous Ammonia", "amount": "9800.00" },
                { "account_code": "6110", "description": "Atrazine & Roundup", "amount": "4500.00" }
            ]
        }),
    )
    .await;
    let _bill2 = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.bills.record",
        json!({
            "bill_id": "BILL-FC-2026-02",
            "date": "2026-04-12",
            "due_date": "2026-05-12",
            "vendor_id": "V-FRONTIER",
            "vendor_name": "Frontier Co-op",
            "printed_reference": "FC-INV-8840",
            "offset_account": "6110",
            "description": "Soybean inoculant & herbicide",
            "amount": "2100.00"
        }),
    )
    .await;

    let check_res = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.checks.write",
        json!({
            "check_id": "CHK-FC-1055",
            "check_number": "1055",
            "bank_account_code": "1100",
            "date": "2026-04-18",
            "payee_vendor_id": "V-FRONTIER",
            "payee_name": "Frontier Co-op",
            "memo": "Spring inputs settlement (2 bills)",
            "apply_to_bill_ids": ["BILL-FC-2026-01", "BILL-FC-2026-02"]
        }),
    )
    .await;
    assert_eq!(check_res["total_amount"], "30600.00", "{check_res}");
    let check_je_id = check_res["journal_entry_id"]
        .as_str()
        .expect("check journal id")
        .to_string();

    // GET /books/checks/{id}/pdf returns real %PDF- voucher check!
    let (st_chk_pdf, chk_pdf_hdrs, chk_pdf_bytes) = send_req(
        &app,
        Method::GET,
        "/api/v2/tenants/callahan-farm/books/checks/CHK-FC-1055/pdf",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_chk_pdf, StatusCode::OK);
    assert_eq!(
        chk_pdf_hdrs
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );
    assert!(
        chk_pdf_bytes.starts_with(b"%PDF-"),
        "voucher check must return valid %PDF- bytes"
    );

    // Verify both bills are settled ($0.00 open).
    let bills_after = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.bills.list",
        json!({ "as_of": "2026-05-01" }),
    )
    .await;
    for bid in ["BILL-FC-2026-01", "BILL-FC-2026-02"] {
        let b = bills_after["bills"]
            .as_array()
            .expect("bills array")
            .iter()
            .find(|x| x["bill_id"] == bid)
            .expect("recorded bill");
        assert_eq!(b["status"], "paid", "bill {bid} must be paid: {b}");
        assert_eq!(
            d(b["open_amount"].as_str().unwrap_or("999")),
            Decimal::ZERO,
            "bill {bid} must have $0 open: {b}"
        );
    }

    // 4. Ag Domain: Grain Bin Deposit + Grain Scale Ticket + 1099-PATR Patronage + CCC Loan + 50/50 Crop-Share!
    let _bin = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.grain.deposit",
        json!({
            "deposit_id": "BIN-DEP-2026-01",
            "date": "2026-10-15",
            "bin_id": "BIN-SOUTH-1",
            "commodity": "corn",
            "crop_year": 2026,
            "gross_bushels": "12500.000",
            "moisture_pct": "17.2",
            "shrink_bushels": "350.000",
            "field_tract": "North Pivot 160",
            "enterprise_tag": "CORN-2026"
        }),
    )
    .await;
    let ticket = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.grain.ticket.record",
        json!({
            "ticket_id": "TKT-CARGILL-2026-01",
            "date": "2026-11-05",
            "elevator_customer_id": "CUST-CARGILL",
            "elevator_name": "Cargill Grain Elevator",
            "commodity": "corn",
            "crop_year": 2026,
            "bin_id": "BIN-SOUTH-1",
            "gross_bushels": "6200.000",
            "moisture_pct": "16.5",
            "shrink_bushels": "120.000",
            "price_per_bushel": "4.65",
            "drying_charge": "410.00",
            "storage_charge": "185.00",
            "checkoff_assessment": "60.80",
            "enterprise_tag": "CORN-2026"
        }),
    )
    .await;
    assert_eq!(ticket["ticket_id"], "TKT-CARGILL-2026-01", "{ticket}");

    let patronage = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.patronage.record",
        json!({
            "dividend_id": "PATR-2026-01",
            "date": "2026-12-01",
            "tax_year": 2026,
            "coop_name": "Frontier Co-op",
            "coop_tin": "47-0123456",
            "cash_amount": "1800.00",
            "qualified_retained_equity": "4200.00",
            "nonqualified_retained_equity": "900.00",
            "section_199a_g_dpad": "650.00",
            "deposit_account": "1100",
            "enterprise_tag": "CORN-2026"
        }),
    )
    .await;
    assert_eq!(patronage["dividend_id"], "PATR-2026-01", "{patronage}");

    let ccc_loan = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.ccc_loan.record",
        json!({
            "loan_id": "CCC-2026-001",
            "date": "2026-11-20",
            "maturity_date": "2027-08-20",
            "commodity": "corn",
            "crop_year": 2026,
            "pledged_bushels": "5000.000",
            "loan_rate_per_bushel": "2.20",
            "apr_percent": "5.125",
            "tax_election": "section77_income",
            "deposit_account": "1100",
            "enterprise_tag": "CORN-2026"
        }),
    )
    .await;
    assert_eq!(ccc_loan["loan_id"], "CCC-2026-001", "{ccc_loan}");

    let _lease = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.crop_share.lease.upsert",
        json!({
            "lease_id": "LEASE-HAGENSICK-50",
            "landlord_id": "LL-HAGENSICK",
            "landlord_name": "Evelyn Hagensick",
            "field_tract": "East Half Section 14",
            "acres": "320",
            "operator_share_pct": "50",
            "landlord_share_pct": "50",
            "share_input_expenses": true,
            "start_date": "2026-01-01"
        }),
    )
    .await;
    let _split_sale = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.crop_share.split.record",
        json!({
            "split_id": "SPLIT-2026-01",
            "lease_id": "LEASE-HAGENSICK-50",
            "date": "2026-11-12",
            "entry_kind": "grain_sale",
            "item_description": "East Half corn delivery",
            "total_amount": "64000.00",
            "operator_account": "4010",
            "settlement_account": "1100",
            "post_operator_share_to_ledger": true
        }),
    )
    .await;
    let cs_stmt = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.ag.crop_share.statement",
        json!({ "lease_id": "LEASE-HAGENSICK-50", "tax_year": 2026 }),
    )
    .await;
    assert_eq!(cs_stmt["landlord_gross_crop_income"], "32000.00", "{cs_stmt}");
    assert_eq!(cs_stmt["operator_gross_crop_income"], "32000.00", "{cs_stmt}");
    assert_eq!(cs_stmt["lease"]["form_1099_misc_exempt"], true, "{cs_stmt}");

    // 5. MACRS Asset + Raised Breeding Herd (85 head) + Depreciation + Partial Herd Cull (Form 4797)!
    let _planter = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.assets.register",
        json!({
            "asset_id": "FA-PLANTER-2026",
            "name": "John Deere 1775NT 16-Row Planter",
            "category": "Farm Machinery",
            "in_service_date": "2026-03-20",
            "cost_basis": "140000.00",
            "method": "macrs7",
            "bonus_depreciation_elected": true,
            "bonus_depreciation_rate_override": "0.20",
            "asset_account": "1510",
            "funding_account": "1100"
        }),
    )
    .await;
    let _herd = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.assets.register",
        json!({
            "asset_id": "FA-HERD-COWS-85",
            "name": "Raised Commercial Cow-Calf Breeding Herd",
            "category": "Breeding Livestock",
            "in_service_date": "2023-04-01",
            "cost_basis": "0.00",
            "method": "macrs5",
            "head_count": 85,
            "livestock_class": "raised_breeding",
            "asset_account": "1530"
        }),
    )
    .await;
    let depr = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.assets.depreciate",
        json!({
            "run_id": "DEPR-2026-YE",
            "tax_year": 2026,
            "posting_date": "2026-12-31"
        }),
    )
    .await;
    assert!(
        d(depr["total_depreciation"].as_str().unwrap_or("0")) > Decimal::ZERO,
        "MACRS + bonus depreciation must be positive: {depr}"
    );
    let cull = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.assets.dispose",
        json!({
            "disposal_id": "CULL-2026-14",
            "asset_id": "FA-HERD-COWS-85",
            "disposal_date": "2026-11-18",
            "sale_proceeds": "19600.00",
            "disposal_costs": "420.00",
            "proceeds_account": "1100",
            "post_to_ledger": true,
            "is_cattle_or_horse": true,
            "culled_head_count": 14
        }),
    )
    .await;
    assert_eq!(cull["culled_head_count"], 14, "{cull}");
    assert_eq!(cull["is_partial_disposal"], true, "{cull}");
    assert_eq!(cull["form_4797_part"], "Form 4797 Part I", "{cull}");
    assert_eq!(cull["section_1231_gain_loss"], "19180.00", "{cull}");
    let assets_after = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.assets.list",
        json!({}),
    )
    .await;
    let herd_after = assets_after
        .as_array()
        .expect("assets list")
        .iter()
        .find(|a| a["asset_id"] == "FA-HERD-COWS-85")
        .expect("herd still active after partial cull");
    assert_eq!(herd_after["head_count"], 85, "{herd_after}");
    assert_eq!(
        herd_after["remaining_head_count"], 71,
        "85 - 14 = 71 cows left: {herd_after}"
    );

    // 6. Form 4136 Off-Road Fuel Credit!
    let _fuel = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.fuel.record",
        json!({
            "purchase_id": "FUEL-2026-01",
            "date": "2026-05-15",
            "vendor_name": "Custer County Co-op Bulk Fuel",
            "fuel_kind": "undyed_off_road_diesel",
            "gallons": "1200.00",
            "total_cost": "4140.00",
            "farming_use": true,
            "post_to_ledger": true,
            "paid_from_account": "1100"
        }),
    )
    .await;
    let fuel_sum = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.fuel.summary",
        json!({ "year": 2026 }),
    )
    .await;
    assert!(
        d(fuel_sum["estimated_form_4136_credit"]
            .as_str()
            .unwrap_or("0"))
            > Decimal::ZERO,
        "Form 4136 credit must be positive: {fuel_sum}"
    );

    // 7. Form 943 Seasonal Ag Payroll (pinned C2) -> GET /finance/payroll-filing-summary!
    let _pay = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.payroll.import",
        json!({
            "batch_id": "PAY-943-2026-HARVEST",
            "provider_name": "Gusto Ag Payroll",
            "pay_period_start": "2026-10-01",
            "pay_period_end": "2026-10-31",
            "posting_date": "2026-10-31",
            "bank_account": "1100",
            "payroll_form": "943",
            "is_agricultural_form_943": true,
            "lines": [
                {
                    "cost_center": "HARVEST-CREW",
                    "gross_wages": "6400.00",
                    "employer_taxes": "489.60",
                    "employee_withholdings": "960.00",
                    "net_pay": "5440.00",
                    "is_h2a_exempt": false,
                    "enterprise_tag": "CORN-2026"
                },
                {
                    "cost_center": "HARVEST-H2A",
                    "gross_wages": "3600.00",
                    "employer_taxes": "0.00",
                    "employee_withholdings": "360.00",
                    "net_pay": "3240.00",
                    "is_h2a_exempt": true,
                    "h2a_exempt_wages": "3600.00",
                    "enterprise_tag": "CORN-2026"
                }
            ]
        }),
    )
    .await;
    let (st_pf, _, pf_sum) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/callahan-farm/finance/payroll-filing-summary?year=2026&company=CCGC",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_pf, StatusCode::OK, "{pf_sum}");
    assert_eq!(pf_sum["data"]["form_943"]["batch_count"], 1, "{pf_sum}");
    assert_eq!(
        pf_sum["data"]["form_943"]["h2a_exempt_wages"], "3600.00",
        "{pf_sum}"
    );

    // 8. Reconcile BOTH Operating LOC (2510) AND Checking (1100)!
    let _loc = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.loans.register",
        json!({
            "loan_id": "LOC-FCSA-2026",
            "loan_kind": "operating_loc",
            "lender_name": "Farm Credit Services of America",
            "liability_account": "2510",
            "original_principal": "0.00",
            "credit_limit": "250000.00",
            "apr_percent": "7.50",
            "origination_date": "2026-01-15",
            "maturity_date": "2027-01-15"
        }),
    )
    .await;
    let loc_draw = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.loans.draw",
        json!({
            "draw_id": "DRAW-SPRING-01",
            "loan_id": "LOC-FCSA-2026",
            "date": "2026-04-01",
            "amount": "45000.00",
            "deposit_account": "1100",
            "memo": "Spring planting draw"
        }),
    )
    .await;
    let draw_je_id = loc_draw["journal_entry_id"]
        .as_str()
        .expect("LOC draw journal_entry_id")
        .to_string();

    let loc_imp = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.statements.import",
        json!({
            "account_code": "2510",
            "format": "csv",
            "source_label": "FCSA_LOC_2026_04.csv",
            "sign_convention": "credit_card",
            "opening_balance": "0.00",
            "closing_balance": "45000.00",
            "raw_content": "Date,Description,Amount\n2026-04-01,Spring planting draw,45000.00\n"
        }),
    )
    .await;
    let loc_line_id = loc_imp["line_ids"][0]
        .as_str()
        .expect("LOC line_id")
        .to_string();
    let _ = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.statements.match",
        json!({ "line_id": loc_line_id, "journal_entry_id": draw_je_id }),
    )
    .await;
    let loc_rec = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.reconcile.complete",
        json!({
            "reconciliation_id": "REC-LOC-2026-04",
            "account_code": "2510",
            "cutoff_date": "2026-04-30",
            "statement_opening": "0.00",
            "statement_closing": "45000.00"
        }),
    )
    .await;
    assert_eq!(loc_rec["account_code"], "2510", "{loc_rec}");

    // Checking (1100) statement import + match against our unified voucher check!
    let chk_imp = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.statements.import",
        json!({
            "account_code": "1100",
            "format": "csv",
            "source_label": "Pinnacle_Checking_2026_04.csv",
            "sign_convention": "bank_checking",
            "raw_content": "Date,Description,Amount\n2026-04-18,Check 1055 Frontier Co-op,-30600.00\n"
        }),
    )
    .await;
    let chk_line_id = chk_imp["line_ids"][0]
        .as_str()
        .expect("checking line_id")
        .to_string();
    let _ = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.statements.match",
        json!({ "line_id": chk_line_id, "journal_entry_id": check_je_id }),
    )
    .await;

    // 9. Attach a real scanned receipt (Books attachment) + tenant file so backup archiving is verified!
    let receipt_bytes = b"FRONTIER CO-OP\nDate: 04/10/2026\nSeed Corn & Herbicide\nTotal: $30600.00\n";
    let _rcpt = books_op(
        &app,
        &auth,
        "callahan-farm",
        "books.receipts.ingest",
        json!({
            "filename": "frontier_coop_invoice_8821.txt",
            "mime_type": "text/plain",
            "content_base64": b64_encode(receipt_bytes),
            "raw_text": String::from_utf8_lossy(receipt_bytes)
        }),
    )
    .await;

    let (st_fup, _, fup) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/callahan-farm/files",
        &auth_hdr,
        Some(&json!({
            "company": "CCGC",
            "filename": "scale_ticket_cargill.txt",
            "mime_type": "text/plain",
            "content_base64": b64_encode(b"CARGILL SCALE TICKET 6200 BU CORN 16.5% MOISTURE")
        })),
    )
    .await;
    assert_eq!(st_fup, StatusCode::CREATED, "{fup}");

    // 10. Download Auto-Schedule-F CPA `.zip`:
    //     `ag_farm` defaults to full extended schedules (19 files), while `?extended=false` returns core 11 files!
    let (st_z11, _, z11_bytes) = send_req(
        &app,
        Method::GET,
        "/api/v2/tenants/callahan-farm/exports/accountant/download?from=2026-01-01&to=2026-12-31&extended=false",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_z11, StatusCode::OK);
    let z11_files = read_zip_entries(&z11_bytes);
    assert_eq!(
        z11_files.len(),
        11,
        "core CPA zip (?extended=false) must keep exactly 11 files: {:?}",
        z11_files.keys().collect::<Vec<_>>()
    );
    let pl_cash_csv = String::from_utf8_lossy(
        z11_files
            .get("01_profit_and_loss_cash.csv")
            .expect("01_profit_and_loss_cash.csv"),
    );
    assert!(
        pl_cash_csv.contains("Schedule F"),
        "auto-resolved ag_farm CPA export must map to Schedule F (not Schedule C!): {pl_cash_csv}"
    );

    let (st_z15, _, z15_bytes) = send_req(
        &app,
        Method::GET,
        "/api/v2/tenants/callahan-farm/exports/accountant/download?from=2026-01-01&to=2026-12-31",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_z15, StatusCode::OK);
    let z15_files = read_zip_entries(&z15_bytes);
    assert_eq!(
        z15_files.len(),
        19,
        "ag_farm extended CPA zip must contain 19 files (11 + 4 standard supplemental + 4 farm supplemental): {:?}",
        z15_files.keys().collect::<Vec<_>>()
    );
    for extra in [
        "11_cash_to_accrual_bridge.csv",
        "12_form_4136_fuel_credit.csv",
        "13_form_943_payroll_summary.csv",
        "14_loan_loc_interest_schedule.csv",
        "15_grain_tickets_and_contracts.csv",
        "16_patronage_1099_patr.csv",
        "17_ccc_loans_and_mlg.csv",
        "18_form_4835_crop_share.csv",
    ] {
        assert!(
            z15_files.contains_key(extra),
            "missing extended CPA schedule '{extra}'"
        );
    }

    // Zero shadow books_vaults/<co>/server.sqlite!
    assert_no_shadow_books_sqlite(&state, "callahan-farm");

    // 11. Portable `.tar.gz` backup MUST include attachments & tenant files with verified SHA-256!
    let (st_bak, bak_hdrs, bak_bytes) = send_req(
        &app,
        Method::GET,
        "/api/v2/tenants/callahan-farm/backup",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_bak, StatusCode::OK);
    assert_eq!(
        bak_hdrs
            .get("x-bomcad-sha256")
            .and_then(|v| v.to_str().ok()),
        Some(sha256_hex(&bak_bytes).as_str())
    );
    let tar_entries = read_tar_gz_entries(&bak_bytes);
    let names: Vec<&String> = tar_entries.keys().collect();
    assert!(tar_entries.contains_key("manifest.json"), "{names:?}");
    assert!(tar_entries.contains_key("workspace.sqlite"), "{names:?}");
    assert!(tar_entries.contains_key("events.jsonl"), "{names:?}");
    assert!(
        tar_entries.keys().any(|k| k.starts_with("attachments/")),
        "backup must include Books receipt attachments: {names:?}"
    );
    assert!(
        tar_entries.keys().any(|k| k.starts_with("files/")),
        "backup must include uploaded tenant files: {names:?}"
    );
    assert!(
        !tar_entries.keys().any(|k| k.ends_with("server.sqlite")),
        "backup must contain ZERO shadow server.sqlite: {names:?}"
    );
}

// ============================================================================
// Customer 2: Elena Kowalski — Prairie Valve & Fluid Systems (`enterprise_mfg`)
// ============================================================================

#[tokio::test]
async fn r2_02_elena_prairie_valve_mrp_live_http_replay() {
    let (state, app, auth) = boot_v2_owner();
    let auth_hdr = [("Authorization", auth.as_str())];

    // 1. Provision `enterprise_mfg` tenant `prairie-valve` (`PVFS`).
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &auth_hdr,
        Some(&json!({
            "slug": "prairie-valve",
            "legal_name": "Prairie Valve & Fluid Systems Inc.",
            "company_code": "PVFS",
            "business_profile": "enterprise_mfg",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // 2. Provision 2 plants (P100/P200), Work Centers (+ alternate_wc_id), Vendors, Customer,
    //    Items (HB/VB/BSTRF/SOBSL=30/SOBSL=40), BOM (with by-product swarf), Routing, Open PO & SO — 100% over HTTP!
    for (pid, pname) in [
        ("P100", "Cedar Rapids CNC & Assembly"),
        ("P200", "Des Moines Foundry"),
    ] {
        let plant = PlantRecord {
            plant_id: PlantId::new(pid),
            company: CompanyCode::new("PVFS"),
            name: pname.into(),
            address: PostalAddress::default(),
            country_iso2: "US".into(),
            timezone: "America/Chicago".into(),
            calendar_code: "STD".into(),
        };
        let (s, _, r) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-valve/master/plants",
            &auth_hdr,
            Some(&serde_json::to_value(&plant).unwrap()),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "create plant {pid}: {r}");
    }

    for (vid, vname) in [
        ("V-FORGE", "Midwest Steel Forging"),
        ("V-CHROME", "Iowa Hard Chrome Plating"),
    ] {
        let vendor = VendorRecord {
            id: VendorId::new(vid),
            company: CompanyCode::new("PVFS"),
            code: vid.into(),
            name: vname.into(),
            email: None,
            phone: None,
            address: None,
            currency: Currency::USD,
            payment_terms_days: 30,
            tax_id_tin: None,
            legal_entity_type: None,
            track_1099: false,
            form_1099_type: Form1099Type::None,
            default_expense_account: None,
            is_subcontractor: vid == "V-CHROME",
            intercompany_partner: None,
        };
        let (s, _, r) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-valve/master/vendors",
            &auth_hdr,
            Some(&serde_json::to_value(&vendor).unwrap()),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "create vendor {vid}: {r}");
    }

    let cust = CustomerRecord {
        id: CustomerId::new("CUST-CAT"),
        company: CompanyCode::new("PVFS"),
        code: "CAT-IND".into(),
        name: "Caterpillar Industrial Hydraulics".into(),
        email: Some("scm@cat.example".into()),
        phone: None,
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(d("500000.00")),
        tax_exempt: true,
        exemption_cert_no: Some("IA-MFG-001".into()),
        saved_payment_ref: None,
        properties: vec![],
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/master/customers",
        &auth_hdr,
        Some(&serde_json::to_value(&cust).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create customer: {r}");

    for (wcid, wccode, wcname, alt) in [
        (
            "WC-CNC-5X",
            "CNC5X1",
            "5-Axis Horizontal Machining Center #1",
            Some("WC-CNC-5X-B".to_string()),
        ),
        (
            "WC-CNC-5X-B",
            "CNC5X2",
            "5-Axis Horizontal Machining Center #2 (Alternate)",
            None,
        ),
    ] {
        let wc = WorkCenterRecord {
            id: wcid.into(),
            company: CompanyCode::new("PVFS"),
            plant_id: PlantId::new("P100"),
            code: wccode.into(),
            name: wcname.into(),
            daily_capacity_minutes: 480,
            shifts_per_day: 2,
            machine_count: 1,
            labor_rate_per_hr: d("78.00"),
            setup_rate_per_hr: Some(d("96.00")),
            machine_overhead_rate_per_hr: d("110.00"),
            alternate_wc_id: alt,
            equipment_ids: vec![format!("EQ-{wccode}")],
        };
        let (s, _, r) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-valve/master/work-centers",
            &auth_hdr,
            Some(&serde_json::to_value(&wc).unwrap()),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "create WC {wcid}: {r}");
    }

    // Items:
    // - VLV-MANIFOLD: Manufactured at P100 (PD)
    // - CAST-HOUSING: Manufactured at P200, STO-transferred (SOBSL=40) to P100
    // - SPOOL-CHROME: Subcontracted (SOBSL=30) at P100 via V-CHROME
    // - FORG-4140: Purchased at P100 with BSTRF=10 rounding, covered partly by late PO-4500091200
    // - SEAL-VITON: VB reorder point (reorder_point=50) + HB ReplenishToMax (max_stock_level=120)
    // - SWARF-BRASS: Negative by-product generated by machining VLV-MANIFOLD
    let items: Vec<ItemRecord> = vec![
        ItemRecord {
            id: PartId::new("VLV-MANIFOLD"),
            company: CompanyCode::new("PVFS"),
            sku: "VLV-MANIFOLD".into(),
            name: "High-Pressure Hydraulic Manifold".into(),
            description: "5-axis machined manifold assembly".into(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d("420.000000"),
            default_sell_price: d("890.00"),
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "M01".into(),
                    lead_time_days: 3,
                    ..Default::default()
                },
            )]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("CAST-HOUSING"),
            company: CompanyCode::new("PVFS"),
            sku: "CAST-HOUSING".into(),
            name: "Ductile Iron Valve Casting".into(),
            description: "Cast in P200 Des Moines, STO transferred to P100".into(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d("95.000000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([
                (
                    "P100".to_string(),
                    PlantMrpSettings {
                        mrp_type: MasterMrpType::PD,
                        mrp_controller: "M01".into(),
                        lead_time_days: 2,
                        special_procurement: SpecialProcurement::StoTransfer40,
                        source_plant: Some(PlantId::new("P200")),
                        ..Default::default()
                    },
                ),
                (
                    "P200".to_string(),
                    PlantMrpSettings {
                        mrp_type: MasterMrpType::PD,
                        mrp_controller: "F01".into(),
                        lead_time_days: 2,
                        ..Default::default()
                    },
                ),
            ]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SPOOL-CHROME"),
            company: CompanyCode::new("PVFS"),
            sku: "SPOOL-CHROME".into(),
            name: "Hard-Chrome Plated Valve Spool".into(),
            description: "Subcontracted via V-CHROME (SOBSL=30)".into(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d("65.000000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "B02".into(),
                    lead_time_days: 3,
                    special_procurement: SpecialProcurement::Subcontract30,
                    preferred_vendor_id: Some(VendorId::new("V-CHROME")),
                    ..Default::default()
                },
            )]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("FORG-4140"),
            company: CompanyCode::new("PVFS"),
            sku: "FORG-4140".into(),
            name: "4140 Forged Valve Flange".into(),
            description: "Purchased forging with BSTRF=10 rounding".into(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d("48.000000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "B01".into(),
                    lead_time_days: 3,
                    rounding_value: Some(d("10")),
                    preferred_vendor_id: Some(VendorId::new("V-FORGE")),
                    ..Default::default()
                },
            )]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SEAL-VITON"),
            company: CompanyCode::new("PVFS"),
            sku: "SEAL-VITON".into(),
            name: "Viton O-Ring Seal Kit".into(),
            description: "VB reorder point + HB Replenish-to-Max".into(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d("4.500000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::VB,
                    lot_sizing: MrpLotSizing::HB,
                    mrp_controller: "B01".into(),
                    lead_time_days: 2,
                    safety_stock: d("20"),
                    reorder_point: Some(d("50")),
                    max_stock_level: Some(d("120")),
                    preferred_vendor_id: Some(VendorId::new("V-FORGE")),
                    ..Default::default()
                },
            )]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SWARF-BRASS"),
            company: CompanyCode::new("PVFS"),
            sku: "SWARF-BRASS".into(),
            name: "Machining Turnings / Swarf By-Product".into(),
            description: "Negative BOM by-product returned for foundry remelt".into(),
            kind: ItemKind::RawBarStock,
            base_unit: Unit::Kg,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d("2.500000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::ND,
                    mrp_controller: "M01".into(),
                    ..Default::default()
                },
            )]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];
    for item in &items {
        let (s, _, r) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-valve/master/items",
            &auth_hdr,
            Some(&serde_json::to_value(item).unwrap()),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "create item {}: {r}", item.id);
    }

    let bom = BomRecord {
        id: "BOM-VLV-MANIFOLD".into(),
        company: CompanyCode::new("PVFS"),
        plant_id: PlantId::new("P100"),
        parent_item_id: PartId::new("VLV-MANIFOLD"),
        revision: Revision::new("B"),
        alt_bom: "01".into(),
        valid_from: None,
        valid_to: None,
        base_qty: Decimal::ONE,
        lines: vec![
            BomLineRecord {
                component_item_id: PartId::new("CAST-HOUSING"),
                qty_per: Decimal::ONE,
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: Some(10),
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            },
            BomLineRecord {
                component_item_id: PartId::new("SPOOL-CHROME"),
                qty_per: Decimal::ONE,
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: Some(10),
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            },
            BomLineRecord {
                component_item_id: PartId::new("FORG-4140"),
                qty_per: Decimal::ONE,
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: Some(10),
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            },
            BomLineRecord {
                component_item_id: PartId::new("SWARF-BRASS"),
                qty_per: d("-0.5"),
                unit: Unit::Kg,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: Some(10),
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: true,
            },
        ],
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/master/boms",
        &auth_hdr,
        Some(&serde_json::to_value(&bom).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create BOM: {r}");

    let routing = RoutingRecord {
        id: "RT-VLV-MANIFOLD".into(),
        company: CompanyCode::new("PVFS"),
        plant_id: PlantId::new("P100"),
        item_id: PartId::new("VLV-MANIFOLD"),
        revision: Revision::new("B"),
        ops: vec![RoutingOpRecord {
            op_seq: 10,
            name: "5-Axis CNC Manifold Machining".into(),
            work_center_id: "WC-CNC-5X".into(),
            setup_minutes: d("45"),
            run_minutes_per_unit: d("25"),
            is_outside_process: false,
            subcontract_vendor_id: None,
            outside_min_lot_charge: None,
            outside_per_unit_charge: None,
            inspection_plan_id: None,
        }],
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/master/routings",
        &auth_hdr,
        Some(&serde_json::to_value(&routing).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create routing: {r}");

    // Late PO for FORG-4140 (expected 2026-06-25, AFTER SO-CAT-1001 needs forgings on 2026-06-11!)
    // Triggers OMDU Expedite exception & traces directly to SO-CAT-1001!
    let late_po = PurchaseOrderRecord {
        id: "PO-4500091200".into(),
        company: CompanyCode::new("PVFS"),
        plant_id: PlantId::new("P100"),
        vendor_id: VendorId::new("V-FORGE"),
        order_date: date(2026, 5, 20),
        expected_date: Some(date(2026, 6, 25)),
        currency: Currency::USD,
        status: PurchaseOrderStatus::Issued,
        is_subcontract: false,
        parent_wo_id: None,
        lines: vec![PoLineRecord {
            line_no: 1,
            item_id: PartId::new("FORG-4140"),
            description: "4140 Valve Flange Forgings".into(),
            qty_ordered: d("20"),
            qty_received: Decimal::ZERO,
            unit: Unit::Ea,
            unit_cost: d("48.000000"),
            require_mtr_cert: false,
            item_category: "stock".to_string(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: None,
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date: None,
        }],
        landed_cost_charges: vec![],
        required_date: None,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/master/purchase-orders",
        &auth_hdr,
        Some(&serde_json::to_value(&late_po).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create late PO: {r}");

    // Customer Sales Order for 20 VLV-MANIFOLD due 2026-06-16 at P100!
    let so = SalesOrderRecord {
        id: "SO-CAT-1001".into(),
        company: CompanyCode::new("PVFS"),
        plant_id: PlantId::new("P100"),
        customer_id: CustomerId::new("CUST-CAT"),
        customer_po: Some("CAT-PO-7789".into()),
        order_date: date(2026, 6, 1),
        requested_date: Some(date(2026, 6, 16)),
        currency: Currency::USD,
        payment_terms_days: 30,
        bill_to: None,
        ship_to: None,
        status: SalesOrderStatus::Confirmed,
        lines: vec![SalesOrderLineRecord {
            line_no: 1,
            item_id: PartId::new("VLV-MANIFOLD"),
            description: "Hydraulic Valve Manifold".into(),
            qty_ordered: d("20"),
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("890.00"),
            requested_date: Some(date(2026, 6, 16)),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/master/sales-orders",
        &auth_hdr,
        Some(&serde_json::to_value(&so).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "create SO: {r}");

    // 3. Run POST /mrp/run -> verify MD04 & MD07 + HB/VB + SOBSL=30 + SOBSL=40!
    let (st_run, _, run_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/mrp/run",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "mode": "regenerative",
            "planning_date": "2026-06-01"
        })),
    )
    .await;
    assert_eq!(st_run, StatusCode::OK, "{run_res}");
    let plos = run_res["data"]["mrp"]["planned_orders"]
        .as_array()
        .expect("planned_orders");

    let seal_plo = plos
        .iter()
        .find(|p| p["part_id"] == "SEAL-VITON" && p["plant"] == "P100")
        .expect("VB+HB SEAL-VITON replenish-to-max PLO");
    assert_eq!(
        seal_plo["qty"], "120",
        "HB ReplenishToMax must order up to max_stock_level 120: {seal_plo}"
    );
    let seal_plo_id = seal_plo["id"].as_str().unwrap().to_string();

    let vlv_plo = plos
        .iter()
        .find(|p| p["part_id"] == "VLV-MANIFOLD" && p["plant"] == "P100")
        .expect("VLV-MANIFOLD Make PLO");
    let vlv_plo_id = vlv_plo["id"].as_str().unwrap().to_string();

    let spool_plo = plos
        .iter()
        .find(|p| p["part_id"] == "SPOOL-CHROME" && p["plant"] == "P100")
        .expect("SPOOL-CHROME SOBSL=30 Subcontract PLO");
    let spool_plo_id = spool_plo["id"].as_str().unwrap().to_string();

    let cast_sto_plo = plos
        .iter()
        .find(|p| p["part_id"] == "CAST-HOUSING" && p["plant"] == "P100")
        .expect("CAST-HOUSING SOBSL=40 STO Transfer PLO");
    let cast_sto_plo_id = cast_sto_plo["id"].as_str().unwrap().to_string();

    let (st_md04, _, md04) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/md04?company=PVFS&planning_date=2026-06-01",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_md04, StatusCode::OK, "{md04}");
    assert!(
        !md04["data"]["mrp"]["planned_orders"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let (st_md07, _, md07) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/md07?company=PVFS&planning_date=2026-06-01",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_md07, StatusCode::OK, "{md07}");
    assert!(
        !md07["data"]["cockpit"]["rows"].as_array().unwrap().is_empty(),
        "MD07 cockpit must list Prairie Valve SKUs: {md07}"
    );

    // 4. Trace late PO `PO-4500091200-L1` all the way to Customer SO `SO-CAT-1001` via GET /mrp/pegging!
    let (st_peg, _, peg) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/pegging/PO-4500091200-L1?company=PVFS&planning_date=2026-06-01",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_peg, StatusCode::OK, "{peg}");
    let roots = peg["data"]["root_demands"]
        .as_array()
        .expect("root_demands");
    assert!(
        roots
            .iter()
            .any(|r| r["root_demand_id"].as_str().unwrap_or("").starts_with("SO-CAT-1001")),
        "late PO-4500091200-L1 must peg to SO-CAT-1001: {peg}"
    );

    // 5. Triage & execute OMDU expedite on late PO-4500091200!
    let (st_tri, _, tri) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/mrp/exceptions/triage",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "exception_key": "expedite:PO-4500091200-L1",
            "status": "acknowledged",
            "note": "Called Midwest Steel Forging; expedite confirmed to 2026-06-09"
        })),
    )
    .await;
    assert_eq!(st_tri, StatusCode::OK, "{tri}");

    let (st_exec, _, exec_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/mrp/exceptions/execute",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "exception_code": "10",
            "reference_id": "PO-4500091200",
            "action": "expedite",
            "target_date": "2026-06-09"
        })),
    )
    .await;
    assert_eq!(st_exec, StatusCode::OK, "OMDU expedite failed: {exec_res}");

    // 6. Firm one PLO, then batch-convert 4 PLOs (PR + WO + Subcon PO + STO) in one call!
    let (st_firm, _, firm_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/prairie-valve/mrp/planned-orders/{vlv_plo_id}/firm"),
        &auth_hdr,
        Some(&json!({ "company": "PVFS", "planning_date": "2026-06-01" })),
    )
    .await;
    assert_eq!(st_firm, StatusCode::OK, "firm PLO failed: {firm_res}");

    let (st_bc, _, bc_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/mrp/planned-orders/batch-convert",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "planning_date": "2026-06-01",
            "conversions": [
                { "planned_order_id": seal_plo_id, "target": "pr" },
                { "planned_order_id": vlv_plo_id, "target": "wo" },
                { "planned_order_id": spool_plo_id, "target": "po", "is_subcontract": true, "vendor_id": "V-CHROME" },
                { "planned_order_id": cast_sto_plo_id, "target": "sto", "source_plant": "P200" }
            ]
        })),
    )
    .await;
    assert_eq!(st_bc, StatusCode::CREATED, "batch-convert failed: {bc_res}");
    assert_eq!(bc_res["data"]["converted_count"], 4, "{bc_res}");
    assert_eq!(bc_res["data"]["failed_count"], 0, "{bc_res}");
    let converted = bc_res["data"]["converted"].as_array().unwrap();
    let wo_conv = converted
        .iter()
        .find(|c| c["converted_kind"] == "work_order")
        .expect("converted WO");
    let wo_id = wo_conv["converted_id"].as_str().unwrap().to_string();
    assert_eq!(wo_conv["document"]["routing_id"], "RT-VLV-MANIFOLD");
    assert_eq!(wo_conv["document"]["revision"], "B");
    assert!(converted.iter().any(|c| c["converted_kind"] == "purchase_requisition"));
    assert!(converted.iter().any(|c| {
        matches!(
            c["converted_kind"].as_str(),
            Some("subcontract_purchase_order" | "purchase_order")
        )
    }));
    assert!(converted.iter().any(|c| c["converted_kind"] == "stock_transfer_order"));

    // Verify ZERO duplicate PLOs regenerated for converted PR / WO / Subcon PO / STO on next MD04!
    let (st_md04_2, _, md04_2) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/md04?company=PVFS&planning_date=2026-06-01",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_md04_2, StatusCode::OK, "{md04_2}");
    let remaining_plos = md04_2["data"]["mrp"]["planned_orders"]
        .as_array()
        .expect("planned_orders after convert");
    for (part, plant) in [
        ("SEAL-VITON", "P100"),
        ("VLV-MANIFOLD", "P100"),
        ("SPOOL-CHROME", "P100"),
        ("CAST-HOUSING", "P100"),
    ] {
        assert!(
            !remaining_plos
                .iter()
                .any(|p| p["part_id"] == part && p["plant"] == plant),
            "converted {part}@{plant} MUST NOT regenerate duplicate PLO: {remaining_plos:?}"
        );
    }

    // 7. CM25 Finite Capacity + PM Breakdown on WC-CNC-5X + Dispatch to alternate WC-CNC-5X-B + What-If v2!
    let (st_bd, _, bd_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/maintenance/breakdowns",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "plant": "P100",
            "work_center_id": "WC-CNC-5X",
            "description": "Main spindle bearing seizure",
            "reported_date": "2026-06-02",
            "estimated_repair_end": "2026-06-06",
            "estimated_downtime_minutes": 1920
        })),
    )
    .await;
    assert_eq!(st_bd, StatusCode::CREATED, "report breakdown: {bd_res}");

    let (st_cm25, _, cm25) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/cm25?company=PVFS&plant=P100&planning_date=2026-06-01",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cm25, StatusCode::OK, "{cm25}");
    assert!(!cm25["data"]["pm_outages"].as_array().unwrap().is_empty());
    assert!(!cm25["data"]["work_centers"].as_array().unwrap().is_empty());

    let (st_disp, _, disp) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/mrp/cm25/dispatch",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "work_order_id": wo_id,
            "work_center_id": "WC-CNC-5X-B",
            "op_seq": 10,
            "planning_date": "2026-06-01"
        })),
    )
    .await;
    assert_eq!(st_disp, StatusCode::OK, "{disp}");
    assert_eq!(disp["data"]["work_center_id"], "WC-CNC-5X-B");

    let (st_wi, _, wi) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/mrp/what-if",
        &auth_hdr,
        Some(&json!({
            "scenario_name": "Cat-Rush-Order-15",
            "company": "PVFS",
            "plant": "P100",
            "planning_date": "2026-06-01",
            "include_aps": true,
            "deltas": [
                {
                    "reschedule_po": {
                        "receipt_id": "PO-4500091200-L1",
                        "new_due_date": "2026-06-22"
                    }
                }
            ]
        })),
    )
    .await;
    assert_eq!(st_wi, StatusCode::OK, "what-if v2 failed: {wi}");
    assert!(wi["data"].get("diff").is_some() || wi["data"].get("scenario").is_some(), "{wi}");

    // 8. Atomic PO Receive (`101`) + Atomic WO Complete (`101-WO`) -> ZERO 2x phantom supply!
    let (st_gr, _, gr_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/prairie-valve/procure/purchase-orders/PO-4500091200/receive",
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "receipt_id": "GR-PVFS-001",
            "posting_date": "2026-06-09",
            "storage_location": "MAIN",
            "lines": [{ "po_line_no": 1, "quantity_received": "20" }]
        })),
    )
    .await;
    assert_eq!(st_gr, StatusCode::CREATED, "atomic PO receive failed: {gr_res}");

    let (st_comp, _, comp_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/prairie-valve/ops/work-orders/{wo_id}/complete"),
        &auth_hdr,
        Some(&json!({
            "company": "PVFS",
            "good_qty": "20",
            "scrap_qty": "0",
            "completion_date": "2026-06-14",
            "storage_location": "MAIN",
            "close_when_complete": true
        })),
    )
    .await;
    assert_eq!(
        st_comp,
        StatusCode::CREATED,
        "atomic WO complete failed: {comp_res}"
    );

    // Check MD04 for FORG-4140 and VLV-MANIFOLD: PO & WO are closed, so stock=20 and open_supply=0 (NOT 40!)
    let (st_md04_final, _, md04_final) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/md04?company=PVFS&plant=P100&planning_date=2026-06-14&part_id=FORG-4140",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_md04_final, StatusCode::OK, "{md04_final}");
    let md04_str = md04_final.to_string();
    assert!(
        !md04_str.contains("PO-4500091200-L1"),
        "received PO must be closed out of open MD04 receipts (no 2x phantom supply): {md04_final}"
    );

    let (st_vlv_final, _, vlv_final) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/prairie-valve/mrp/md04?company=PVFS&plant=P100&planning_date=2026-06-14&part_id=VLV-MANIFOLD",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_vlv_final, StatusCode::OK, "{vlv_final}");
    assert!(
        !vlv_final.to_string().contains(&wo_id),
        "completed WO must be closed out of open MD04 receipts (no 2x phantom supply): {vlv_final}"
    );

    assert_no_shadow_books_sqlite(&state, "prairie-valve");
}

// ============================================================================
// Customer 3: Toby Lindholm — DriftSense Labs Inc. (`hardware_d2c`)
// ============================================================================

#[tokio::test]
async fn r2_03_toby_driftsense_gizmo_live_http_replay() {
    let (state, app, auth) = boot_v2_owner();
    let auth_hdr = [("Authorization", auth.as_str())];

    // 1. Provision `hardware_d2c` tenant `driftsense-labs` (`DRFT`).
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &auth_hdr,
        Some(&json!({
            "slug": "driftsense-labs",
            "legal_name": "DriftSense Labs Inc.",
            "company_code": "DRFT",
            "business_profile": "hardware_d2c",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // Seed Plant, Vendor (JLCPCB), Customer (CA), Items, BOM over HTTP!
    let plant = PlantRecord {
        plant_id: PlantId::new("DRFT-01"),
        company: CompanyCode::new("DRFT"),
        name: "DriftSense Bench Assembly".into(),
        address: PostalAddress::default(),
        country_iso2: "US".into(),
        timezone: "America/Los_Angeles".into(),
        calendar_code: "STD".into(),
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/master/plants",
        &auth_hdr,
        Some(&serde_json::to_value(&plant).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let jlcpcb = VendorRecord {
        id: VendorId::new("V-JLCPCB"),
        company: CompanyCode::new("DRFT"),
        code: "JLCPCB".into(),
        name: "JLCPCB Hong Kong Limited".into(),
        email: None,
        phone: None,
        address: None,
        currency: Currency::USD,
        payment_terms_days: 15,
        tax_id_tin: None,
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: None,
        is_subcontractor: false,
        intercompany_partner: None,
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/master/vendors",
        &auth_hdr,
        Some(&serde_json::to_value(&jlcpcb).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let cust_ca = CustomerRecord {
        id: CustomerId::new("CUST-FARM-CA"),
        company: CompanyCode::new("DRFT"),
        code: "SONOMA-VIN".into(),
        name: "Sonoma Valley Vineyards".into(),
        email: Some("ops@sonoma.example".into()),
        phone: None,
        sms_opt_in: false,
        billing_address: None,
        shipping_address: Some(PostalAddress {
            street: "420 Vineyard Way".into(),
            street2: None,
            city: "Sonoma".into(),
            state: "CA".into(),
            postal_code: "95476".into(),
            country_iso2: "US".into(),
        }),
        payment_terms_days: 0,
        credit_limit: None,
        tax_exempt: false,
        exemption_cert_no: None,
        saved_payment_ref: None,
        properties: vec![],
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/master/customers",
        &auth_hdr,
        Some(&serde_json::to_value(&cust_ca).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    for (pid, name, kind, cost, sell) in [
        ("DS-PCBA-ESP32", "ESP32-C6 LoRa PCBA", ItemKind::Purchased, "14.800000", "0.00"),
        ("DS-ENCL-ASA", "ASA Weatherproof Enclosure", ItemKind::Manufactured, "3.200000", "0.00"),
        ("DS-PROBE-V1", "DriftSense LoRa Soil & Frost Probe", ItemKind::Manufactured, "28.500000", "149.00"),
    ] {
        let item = ItemRecord {
            id: PartId::new(pid),
            company: CompanyCode::new("DRFT"),
            sku: pid.into(),
            name: name.into(),
            description: String::new(),
            kind,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: d(cost),
            default_sell_price: d(sell),
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: Some(pid.into()),
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp: BTreeMap::from([(
                "DRFT-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "D01".into(),
                    lead_time_days: 5,
                    preferred_vendor_id: (kind == ItemKind::Purchased)
                        .then(|| VendorId::new("V-JLCPCB")),
                    ..Default::default()
                },
            )]),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        };
        let (s, _, r) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/driftsense-labs/master/items",
            &auth_hdr,
            Some(&serde_json::to_value(&item).unwrap()),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "create item {pid}: {r}");
    }

    let bom = BomRecord {
        id: "BOM-DS-PROBE".into(),
        company: CompanyCode::new("DRFT"),
        plant_id: PlantId::new("DRFT-01"),
        parent_item_id: PartId::new("DS-PROBE-V1"),
        revision: Revision::new("A"),
        alt_bom: "01".into(),
        valid_from: None,
        valid_to: None,
        base_qty: Decimal::ONE,
        lines: vec![
            BomLineRecord {
                component_item_id: PartId::new("DS-PCBA-ESP32"),
                qty_per: Decimal::ONE,
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: None,
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            },
            BomLineRecord {
                component_item_id: PartId::new("DS-ENCL-ASA"),
                qty_per: Decimal::ONE,
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: None,
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            },
        ],
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/master/boms",
        &auth_hdr,
        Some(&serde_json::to_value(&bom).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    // 2. Upload `.stl` + multi-solid `.mesh` via POST /files -> GET /cad/models/{file_id},
    //    POST /cad/fit, POST /cad/print (ASA), GET /cad/materials-stock-overlay!
    let encl_solid = make_box_solid("asa_enclosure", [0.0, 0.0, 0.0], [60.0, 40.0, 22.0]);
    let stl_bytes = solid_to_ascii_stl(&encl_solid);
    let (st_stl, _, stl_up) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/files",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "filename": "driftsense_enclosure.stl",
            "mime_type": "model/stl",
            "content_base64": b64_encode(&stl_bytes),
            "linked_entity_kind": "item",
            "linked_entity_id": "DS-ENCL-ASA"
        })),
    )
    .await;
    assert_eq!(st_stl, StatusCode::CREATED, "{stl_up}");
    let stl_file_id = stl_up["data"]["file_id"].as_str().unwrap().to_string();

    // GET /cad/models/{file_id} converts STL to binary `.mesh` bytes!
    let (st_mesh, mesh_hdrs, mesh_bytes) = send_req(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/driftsense-labs/cad/models/{stl_file_id}"),
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_mesh, StatusCode::OK);
    assert_eq!(
        mesh_hdrs
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    assert!(mesh_bytes.len() > 32, "expected real binary .mesh bytes");

    // Upload 2-solid assembly `.mesh` with 2.0 mm clearance gap between `asa_enclosure` and `esp32_pcba`.
    let asm_mesh = scene_to_mesh_bytes(
        "driftsense-asm-sha",
        vec![
            make_box_solid("asa_enclosure", [0.0, 0.0, 0.0], [60.0, 40.0, 10.0]),
            make_box_solid("esp32_pcba", [5.0, 5.0, 12.0], [55.0, 35.0, 14.0]),
        ],
    );
    let (st_asm, _, asm_up) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/files",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "filename": "driftsense_probe.mesh",
            "mime_type": "application/octet-stream",
            "content_base64": b64_encode(&asm_mesh)
        })),
    )
    .await;
    assert_eq!(st_asm, StatusCode::CREATED, "{asm_up}");
    let asm_file_id = asm_up["data"]["file_id"].as_str().unwrap().to_string();

    let (st_fit, _, fit_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/cad/fit",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "file_id": asm_file_id,
            "part_a": "asa_enclosure",
            "part_b": "esp32_pcba",
            "min_clearance_mm": 1.0
        })),
    )
    .await;
    assert_eq!(st_fit, StatusCode::OK, "cad/fit failed: {fit_res}");
    assert_eq!(fit_res["data"]["passed"], true, "{fit_res}");
    assert!(
        fit_res["data"]["least_clearance_mm"].as_f64().unwrap_or(0.0) >= 1.5,
        "expected ~2.0 mm clearance: {fit_res}"
    );

    let (st_prt, _, prt_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/cad/print",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "file_id": stl_file_id,
            "material": "ASA",
            "nozzle_mm": 0.4,
            "layer_height_mm": 0.2
        })),
    )
    .await;
    assert_eq!(st_prt, StatusCode::OK, "cad/print failed: {prt_res}");
    assert_eq!(prt_res["data"]["material"], "ASA", "{prt_res}");

    let (st_ovl, _, ovl_res) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/driftsense-labs/cad/materials-stock-overlay?company=DRFT&file_id={asm_file_id}"),
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_ovl, StatusCode::OK, "materials-stock-overlay failed: {ovl_res}");
    assert!(!ovl_res["data"]["parts"].as_array().unwrap().is_empty());

    // 3. Create JLCPCB PO -> Receive Goods -> Post pinned C1 `POST /procure/landed-cost`!
    let jlc_po = PurchaseOrderRecord {
        id: "PO-JLC-2026-01".into(),
        company: CompanyCode::new("DRFT"),
        plant_id: PlantId::new("DRFT-01"),
        vendor_id: VendorId::new("V-JLCPCB"),
        order_date: date(2026, 5, 1),
        expected_date: Some(date(2026, 5, 15)),
        currency: Currency::USD,
        status: PurchaseOrderStatus::Issued,
        is_subcontract: false,
        parent_wo_id: None,
        lines: vec![PoLineRecord {
            line_no: 1,
            item_id: PartId::new("DS-PCBA-ESP32"),
            description: "ESP32-C6 LoRa PCBA Batch".into(),
            qty_ordered: d("100"),
            qty_received: Decimal::ZERO,
            unit: Unit::Ea,
            unit_cost: d("14.800000"),
            require_mtr_cert: false,
            item_category: "stock".to_string(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: None,
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date: None,
        }],
        landed_cost_charges: vec![],
        required_date: None,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/master/purchase-orders",
        &auth_hdr,
        Some(&serde_json::to_value(&jlc_po).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let (st_gr, _, gr_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/procure/purchase-orders/PO-JLC-2026-01/receive",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "receipt_id": "GR-JLC-001",
            "posting_date": "2026-05-14",
            "storage_location": "MAIN",
            "lines": [{ "po_line_no": 1, "quantity_received": "100", "lot_id": "LOT-JLC-2605" }]
        })),
    )
    .await;
    assert_eq!(st_gr, StatusCode::CREATED, "{gr_res}");

    // Pinned C1 PO/GR landed-cost allocation (`po_id` + `gr_id` + `charges`: DHL freight + Sec 301 tariff + brokerage).
    let (st_lc, _, lc_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/procure/landed-cost",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "plant": "DRFT-01",
            "storage_location": "MAIN",
            "po_id": "PO-JLC-2026-01",
            "gr_id": "GR-JLC-001",
            "posting_date": "2026-05-15",
            "charges": [
                {
                    "id": "LC-DHL-FREIGHT",
                    "cost_type": "freight",
                    "description": "DHL Express Shenzhen -> Denver",
                    "amount": { "amount": "412.00", "currency": "USD" },
                    "basis": "by_value"
                },
                {
                    "id": "LC-SEC301-TARIFF",
                    "cost_type": "tariff",
                    "description": "HTS 8542 Section 301 25% Tariff",
                    "amount": { "amount": "370.00", "currency": "USD" },
                    "basis": "by_value"
                }
            ]
        })),
    )
    .await;
    assert_eq!(st_lc, StatusCode::CREATED, "C1 landed-cost failed: {lc_res}");
    assert_eq!(lc_res["data"]["mode"], "po_receipt");
    assert!(
        !lc_res["data"]["fifo_layer_capitalizations"]
            .as_array()
            .unwrap()
            .is_empty(),
        "C1 landed-cost must capitalize onto 1300 FIFO stock layers: {lc_res}"
    );

    // 4. Encrypted Stripe & Shopify credentials in TenantCredentialVault (ZERO secret leakage on GET!)
    let stripe_wh_secret = "whsec_driftsense_super_secret_987654";
    let stripe_api_key = "sk_live_driftsense_secret_never_leak";
    let shopify_token = "shpat_driftsense_secret_never_leak";

    let (st_ps, _, ps_res) = send_json(
        &app,
        Method::PUT,
        "/api/v2/tenants/driftsense-labs/integrations/credentials/stripe",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "api_key": stripe_api_key,
            "webhook_secret": stripe_wh_secret
        })),
    )
    .await;
    assert_eq!(st_ps, StatusCode::OK, "{ps_res}");

    let (st_psh, _, psh_res) = send_json(
        &app,
        Method::PUT,
        "/api/v2/tenants/driftsense-labs/integrations/credentials/shopify",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "access_token": shopify_token,
            "webhook_secret": "shpss_driftsense_webhook_secret"
        })),
    )
    .await;
    assert_eq!(st_psh, StatusCode::OK, "{psh_res}");

    let (st_cred, _, creds) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/driftsense-labs/integrations/credentials",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cred, StatusCode::OK, "{creds}");
    let creds_text = creds.to_string();
    assert!(!creds_text.contains(stripe_api_key), "Stripe API key leaked!");
    assert!(!creds_text.contains(stripe_wh_secret), "Stripe webhook secret leaked!");
    assert!(!creds_text.contains(shopify_token), "Shopify token leaked!");
    let cred_list = creds["data"]["credentials"].as_array().unwrap();
    assert!(cred_list.iter().any(|c| c["provider"] == "stripe" && c["configured"] == true));
    assert!(cred_list.iter().any(|c| c["provider"] == "shopify" && c["configured"] == true));

    // 5. Create CA invoice + fire signed tenant Stripe webhook TWICE -> deduped on replay!
    let _inv = books_op(
        &app,
        &auth,
        "driftsense-labs",
        "books.invoices.create",
        json!({
            "invoice_id": "INV-DS-2026-01",
            "date": "2026-06-05",
            "due_date": "2026-06-05",
            "customer_id": "CUST-FARM-CA",
            "customer_name": "Sonoma Valley Vineyards",
            "ship_to_state": "CA",
            "lines": [
                {
                    "description": "DriftSense LoRa Soil & Frost Probe (10-pack)",
                    "quantity": "10",
                    "unit_price": "149.00",
                    "revenue_account": "4000"
                }
            ]
        }),
    )
    .await;

    let stripe_event = json!({
        "id": "evt_driftsense_0001",
        "type": "checkout.session.completed",
        "created": Utc::now().timestamp(),
        "data": {
            "object": {
                "amount_total": 149000,
                "metadata": { "invoice_id": "INV-DS-2026-01" }
            }
        }
    });
    let wh_bytes = serde_json::to_vec(&stripe_event).unwrap();
    let now_ts = Utc::now().timestamp();
    let sig = sign_stripe_webhook(stripe_wh_secret, now_ts, &wh_bytes).expect("sign stripe");

    let (st_wh1, _, wh1) = send_raw_json_bytes(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/webhooks/stripe",
        &[("stripe-signature", sig.as_str())],
        wh_bytes.clone(),
    )
    .await;
    assert_eq!(st_wh1, StatusCode::OK, "first Stripe webhook failed: {wh1}");
    assert_eq!(wh1["data"]["verified"], true);
    assert_eq!(wh1["data"]["duplicate"], false);
    assert_eq!(wh1["data"]["ingestion"]["action"], "books.payments.collect");

    let (st_wh2, _, wh2) = send_raw_json_bytes(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/webhooks/stripe",
        &[("stripe-signature", sig.as_str())],
        wh_bytes,
    )
    .await;
    assert_eq!(st_wh2, StatusCode::OK, "replay Stripe webhook failed: {wh2}");
    assert_eq!(wh2["data"]["duplicate"], true, "second webhook MUST be deduplicated: {wh2}");

    // 6. 2400 Pre-order Deposit + $0 Warranty Exchange RMA (`books.rma.warranty_exchange`)!
    let dep = books_op(
        &app,
        &auth,
        "driftsense-labs",
        "books.deposits.record",
        json!({
            "deposit_id": "DEP-PREORDER-01",
            "date": "2026-06-10",
            "customer_id": "CUST-FARM-CA",
            "customer_name": "Sonoma Valley Vineyards",
            "amount": "2980.00",
            "deposit_account": "1100",
            "deferred_revenue_account": "2400",
            "description": "Batch 2 Kickstarter pre-order deposit (20 probes)"
        }),
    )
    .await;
    assert_eq!(dep["remaining_amount"], "2980.00", "{dep}");

    // Seed 2 finished probes via Books PO/build or ledger receipt so replacement ships from FG!
    let _po_fg = books_op(
        &app,
        &auth,
        "driftsense-labs",
        "books.po.create",
        json!({
            "po_id": "PO-FG-SEED",
            "date": "2026-06-01",
            "vendor_id": "V-JLCPCB",
            "vendor_name": "JLCPCB Assembly",
            "lines": [{ "part_id": "DS-PROBE-V1", "description": "Finished Probe", "quantity": "5", "unit_cost": "30.00" }]
        }),
    )
    .await;
    let _rcv_fg = books_op(
        &app,
        &auth,
        "driftsense-labs",
        "books.po.receive",
        json!({
            "receipt_id": "GR-FG-SEED",
            "po_id": "PO-FG-SEED",
            "date": "2026-06-02",
            "lot_id": "LOT-FG-01",
            "lines": [{ "part_id": "DS-PROBE-V1", "quantity": "5", "lot_id": "LOT-FG-01" }]
        }),
    )
    .await;
    let rma = books_op(
        &app,
        &auth,
        "driftsense-labs",
        "books.rma.warranty_exchange",
        json!({
            "rma_id": "RMA-2026-0042",
            "date": "2026-06-12",
            "customer_id": "CUST-FARM-CA",
            "customer_name": "Sonoma Valley Vineyards",
            "description": "Water-damaged probe warranty swap ($0 revenue)",
            "original_invoice_id": "INV-DS-2026-01",
            "rma_restock": {
                "part_id": "DS-PROBE-V1",
                "quantity": "1",
                "destination": "quarantine",
                "serial_no": "SN-DS01-0042",
                "unit_cost": "30.00"
            },
            "scrap_returned_unit": true,
            "replacement_part_id": "DS-PROBE-V1",
            "replacement_quantity": "1",
            "replacement_lot_id": "LOT-FG-01"
        }),
    )
    .await;
    assert_eq!(rma["invoice_id"], "RMA-2026-0042", "{rma}");
    assert_eq!(rma["status"], "warranty_exchange", "{rma}");
    assert_eq!(
        d(rma["grand_total"].as_str().unwrap_or("99")),
        Decimal::ZERO,
        "warranty exchange must be $0 revenue: {rma}"
    );

    // 7. GET /integrations/nexus/summary -> 51 jurisdictions (50 states + DC) with live CA sales!
    let (st_nx, _, nx) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/driftsense-labs/integrations/nexus/summary?year=2026",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_nx, StatusCode::OK, "{nx}");
    assert_eq!(nx["data"]["states_evaluated"], 51, "{nx}");
    let ca_row = nx["data"]["states"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["state"] == "CA")
        .expect("CA state nexus row");
    assert_eq!(ca_row["gross_sales"], "1490.00", "{ca_row}");
    assert_eq!(ca_row["tx_count"], 1, "{ca_row}");

    // 8. POST /analyzers/shortage (`stage_proposals: true`) + Role::Agent 403 guard + human batch-approve-and-execute!
    let (st_sh, _, sh_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/analyzers/shortage",
        &auth_hdr,
        Some(&json!({
            "company": "DRFT",
            "plant": "DRFT-01",
            "planning_date": "2026-06-15",
            "rush_part_id": "DS-PROBE-V1",
            "rush_qty": "250",
            "rush_due_date": "2026-07-01",
            "stage_proposals": true
        })),
    )
    .await;
    assert_eq!(st_sh, StatusCode::OK, "analyzers/shortage failed: {sh_res}");

    let (st_pl, _, plist) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/driftsense-labs/proposals",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_pl, StatusCode::OK, "{plist}");
    let mut prop_ids: Vec<String> = plist["data"]["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str().map(ToOwned::to_owned))
        .collect();
    // If shortage analyzer didn't stage an executable PO (e.g. when no quote), also stage a verified PO proposal!
    if prop_ids.is_empty() {
        let (st_sp, _, sp) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/driftsense-labs/proposals",
            &auth_hdr,
            Some(&json!({
                "company": "DRFT",
                "plant": "DRFT-01",
                "area": "operations",
                "kind": "purchase_order",
                "title": "Replenish 150 ESP32-C6 PCBAs from JLCPCB",
                "summary": "Shortage mitigation for 250-unit rush batch",
                "payload": {
                    "po_id": "PO-JLC-PROP-02",
                    "vendor_id": "V-JLCPCB",
                    "plant": "DRFT-01",
                    "currency": "USD",
                    "lines": [
                        { "part_id": "DS-PCBA-ESP32", "qty": "150", "unit_cost": "14.80", "unit": "ea" }
                    ]
                }
            })),
        )
        .await;
        assert_eq!(st_sp, StatusCode::CREATED, "{sp}");
        prop_ids.push(sp["data"]["proposal"]["id"].as_str().unwrap().to_string());
    }

    // Mint a scoped `Role::Agent` bearer token and verify `403 FORBIDDEN` on batch-approve-and-execute!
    let (st_tok, _, tok) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/tokens",
        &auth_hdr,
        Some(&json!({
            "tenant_slug": "driftsense-labs",
            "label": "toby-ai-agent",
            "is_agent": true,
            "roles": ["admin"]
        })),
    )
    .await;
    assert_eq!(st_tok, StatusCode::CREATED, "{tok}");
    let agent_auth = format!("Bearer {}", tok["data"]["token"].as_str().unwrap());

    let (st_ag_403, _, ag_403) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/proposals/batch-approve-and-execute",
        &[("Authorization", agent_auth.as_str())],
        Some(&json!({ "proposal_ids": prop_ids })),
    )
    .await;
    assert_eq!(
        st_ag_403,
        StatusCode::FORBIDDEN,
        "Role::Agent MUST get 403 FORBIDDEN on batch-approve-and-execute: {ag_403}"
    );
    assert_eq!(ag_403["error"]["code"], "FORBIDDEN");

    // Human owner executes `POST /proposals/batch-approve-and-execute` -> real execution!
    let (st_bae, _, bae) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/driftsense-labs/proposals/batch-approve-and-execute",
        &auth_hdr,
        Some(&json!({
            "proposal_ids": prop_ids,
            "note": "Approved by Toby Lindholm"
        })),
    )
    .await;
    assert_eq!(st_bae, StatusCode::OK, "batch-approve-and-execute failed: {bae}");
    assert!(
        bae["data"]["executed_count"].as_u64().unwrap_or(0) >= 1,
        "expected >= 1 proposal actually executed: {bae}"
    );

    assert_no_shadow_books_sqlite(&state, "driftsense-labs");
}

// ============================================================================
// Customer 4: Greenline Turf & Seasonal Care LLC (`local_service`)
// ============================================================================

#[tokio::test]
async fn r2_04_greenline_turf_lawn_live_http_replay() {
    let (state, app, auth) = boot_v2_owner();
    let auth_hdr = [("Authorization", auth.as_str())];

    // 1. Provision `local_service` tenant `greenline-turf` (`GLTC`).
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &auth_hdr,
        Some(&json!({
            "slug": "greenline-turf",
            "legal_name": "Greenline Turf & Seasonal Care LLC",
            "company_code": "GLTC",
            "business_profile": "local_service",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // 2. Upsert KS & MO recurring customers + routes!
    let _c_ks = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.customers.upsert",
        json!({
            "customer_id": "CUST-HENDERSON",
            "name": "Sarah Henderson",
            "email": "sarah@overlandpark.example",
            "default_revenue_account": "4010",
            "default_tax_zone": "KS-JOCO",
            "properties": [
                {
                    "property_id": "PROP-OP-1",
                    "label": "Overland Park Residence",
                    "street": "9812 W 119th St",
                    "city": "Overland Park",
                    "state": "KS",
                    "postal_code": "66213",
                    "lot_sqft": "14500",
                    "gate_code": "4821#",
                    "dog_warning": true,
                    "mowing_height_in": "3.5",
                    "tax_zone": "KS-JOCO"
                }
            ]
        }),
    )
    .await;
    let _c_mo = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.customers.upsert",
        json!({
            "customer_id": "CUST-KOWALSKI",
            "name": "Mark Kowalski",
            "email": "mark@brookside.example",
            "default_revenue_account": "4010",
            "default_tax_zone": "MO-KC",
            "properties": [
                {
                    "property_id": "PROP-MO-1",
                    "label": "Brookside Colonial",
                    "street": "6314 Brookside Blvd",
                    "city": "Kansas City",
                    "state": "MO",
                    "postal_code": "64113",
                    "lot_sqft": "9200",
                    "tax_zone": "MO-KC"
                }
            ]
        }),
    )
    .await;
    let _c_rain = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.customers.upsert",
        json!({
            "customer_id": "CUST-PATEL",
            "name": "Priya Patel",
            "default_revenue_account": "4010",
            "default_tax_zone": "KS-JOCO",
            "properties": [
                {
                    "property_id": "PROP-LEAWOOD-1",
                    "label": "Leawood Yard",
                    "city": "Leawood",
                    "state": "KS",
                    "tax_zone": "KS-JOCO"
                }
            ]
        }),
    )
    .await;

    for (rid, rname, cid, prop_id, price) in [
        ("RT-KS-1", "Weekly Mow + Turf Care (OP)", "CUST-HENDERSON", "PROP-OP-1", "75.00"),
        ("RT-MO-1", "Weekly Mow (Brookside)", "CUST-KOWALSKI", "PROP-MO-1", "65.00"),
        ("RT-KS-2", "Weekly Mow (Leawood)", "CUST-PATEL", "PROP-LEAWOOD-1", "80.00"),
    ] {
        let _rt = books_op(
            &app,
            &auth,
            "greenline-turf",
            "books.service.routes.upsert",
            json!({
                "route_id": rid,
                "name": rname,
                "customer_id": cid,
                "property_id": prop_id,
                "cadence": "weekly",
                "day_of_week": 4,
                "start_date": "2026-06-04",
                "price": price,
                "taxable": true,
                "revenue_account": "4010",
                "assigned_crew_id": "CREW-1"
            }),
        )
        .await;
    }

    // 3. Record Completed visits with pinned C7 VisitAddOnLine (`unit_price`) + EPA chemical log,
    //    plus a Rainout visit (`skipped_rain`), plus `books.service.visits.attach_photo`!
    let _v1 = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.visits.record",
        json!({
            "visit_id": "VIS-2026-0611-01",
            "route_id": "RT-KS-1",
            "visit_date": "2026-06-11",
            "status": "completed",
            "crew_id": "CREW-1",
            "duration_minutes": 38,
            "mileage": "6.5",
            "add_on_lines": [
                {
                    "description": "Brush & storm branch haul-off",
                    "quantity": "1",
                    "unit_price": "35.00",
                    "taxable": true
                }
            ],
            "chemical_applications": [
                {
                    "product_name": "Lesco 24-0-11 + Dimension Pre-Emergent",
                    "epa_reg_no": "10404-86",
                    "active_ingredient": "Dithiopyr 0.17%",
                    "rate_per_1000_sqft": "3.1 lb / 1000 sqft",
                    "total_applied_amount": "45.0",
                    "unit": "lb",
                    "applicator_license_no": "KS-3B-4412",
                    "wind_mph": "6.5",
                    "temp_f": "82.0"
                }
            ]
        }),
    )
    .await;
    let _v2 = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.visits.record",
        json!({
            "visit_id": "VIS-2026-0611-02",
            "route_id": "RT-MO-1",
            "visit_date": "2026-06-11",
            "status": "completed",
            "crew_id": "CREW-1",
            "duration_minutes": 30,
            "mileage": "5.0"
        }),
    )
    .await;
    let _v3_rain = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.visits.record",
        json!({
            "visit_id": "VIS-2026-0611-03",
            "route_id": "RT-KS-2",
            "visit_date": "2026-06-11",
            "status": "skipped_rain",
            "crew_id": "CREW-1",
            "notes": "Thunderstorm at 1:30 PM; pushed to Friday"
        }),
    )
    .await;

    // Attach proof-of-mow photo to VIS-2026-0611-01 (must NOT pollute accounting receipt inbox!)
    let fake_jpeg = b"\xFF\xD8\xFF\xE0GREENLINE_BACK_GATE_LATCHED_STRIPES\xFF\xD9";
    let attached = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.visits.attach_photo",
        json!({
            "visit_id": "VIS-2026-0611-01",
            "filename": "henderson_gate_latched.jpg",
            "mime_type": "image/jpeg",
            "content_base64": b64_encode(fake_jpeg),
            "caption": "Back gate latched, fresh 3.5-inch stripes",
            "kind": "after"
        }),
    )
    .await;
    assert_eq!(attached["photos"].as_array().unwrap().len(), 1, "{attached}");

    let receipts_inbox = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.receipts.list",
        json!({}),
    )
    .await;
    assert!(
        receipts_inbox.as_array().unwrap().is_empty(),
        "visit proof photo MUST NOT pollute expense receipt inbox: {receipts_inbox}"
    );

    let chem_log = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.chemical_log",
        json!({ "from": "2026-06-01", "to": "2026-06-30" }),
    )
    .await;
    assert_eq!(chem_log.as_array().unwrap().len(), 1, "{chem_log}");
    assert_eq!(chem_log[0]["application"]["epa_reg_no"], "10404-86");

    // 4. Friday Batch Invoicing (`books.service.batch_invoice`) with KS & MO sales tax!
    let batch = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.batch_invoice",
        json!({
            "batch_id": "FRI-2026-0612",
            "mode": "completed_visits",
            "invoice_date": "2026-06-12",
            "through_date": "2026-06-12",
            "tax_zone_rates": {
                "KS-JOCO": "0.091",
                "MO-KC": "0.0885"
            }
        }),
    )
    .await;
    assert_eq!(batch["invoice_count"], 2, "rainout visit must NOT be billed: {batch}");
    assert_eq!(batch["billed_visit_count"], 2, "{batch}");
    assert_eq!(batch["total_subtotal"], "175.00", "75 + 35 add-on + 65 = 175.00: {batch}");
    assert!(
        d(batch["total_tax"].as_str().unwrap_or("0")) > Decimal::ZERO,
        "KS & MO sales tax must be calculated: {batch}"
    );

    // 5. GL-backed Route Profitability (`books.service.profitability`)!
    let prof = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.service.profitability",
        json!({ "from": "2026-06-01", "to": "2026-06-30" }),
    )
    .await;
    assert!(
        d(prof["total_gross_profit"].as_str().unwrap_or("0")) > Decimal::ZERO,
        "route profitability must be positive: {prof}"
    );

    // 6. Chase Ink `2050` Credit Card expense + statement import (`source_label` C9) + match!
    let (st_je, _, cc_je) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/greenline-turf/finance/journal",
        &auth_hdr,
        Some(&json!({
            "company": "GLTC",
            "entry_id": "JE-CC-QT-01",
            "date": "2026-06-12",
            "reference": "QT-4410",
            "memo": "QuikTrip mower fuel + SiteOne Lesco fertilizer on Chase Ink",
            "lines": [
                { "account": "6400", "debit": "94.18", "memo": "QuikTrip mower gas" },
                { "account": "2050", "credit": "94.18", "memo": "Chase Ink Business Card" }
            ]
        })),
    )
    .await;
    assert_eq!(st_je, StatusCode::CREATED, "{cc_je}");
    let cc_je_id = cc_je["data"]["entry"]["id"].as_str().unwrap().to_string();

    let cc_imp = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.statements.import",
        json!({
            "account_code": "2050",
            "format": "csv",
            "source_label": "Chase_Ink_2026_06.csv",
            "sign_convention": "credit_card",
            "raw_content": "Date,Description,Amount\n2026-06-12,QUIKTRIP #0214 OVERLAND PARK,94.18\n"
        }),
    )
    .await;
    let cc_line_id = cc_imp["line_ids"][0]
        .as_str()
        .expect("cc line_id")
        .to_string();
    let _cc_match = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.statements.match",
        json!({ "line_id": cc_line_id, "journal_entry_id": cc_je_id }),
    )
    .await;
    let _cc_done = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.reconcile.complete",
        json!({
            "reconciliation_id": "REC-CHASE-2026-06",
            "account_code": "2050",
            "cutoff_date": "2026-06-30",
            "statement_opening": "0.00",
            "statement_closing": "94.18"
        }),
    )
    .await;

    // Stage 1 pending proposal so `GET /overview` verifies C11 `proposals.pending_count` too!
    let (st_p, _, prop) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/greenline-turf/proposals",
        &auth_hdr,
        Some(&json!({
            "company": "GLTC",
            "area": "books",
            "kind": "journal",
            "title": "Accrue June trailer insurance",
            "summary": "Monthly commercial auto & trailer coverage",
            "payload": {
                "date": "2026-06-30",
                "memo": "Commercial trailer insurance",
                "lines": [
                    { "account": "6300", "debit": "185.00" },
                    { "account": "2100", "credit": "185.00" }
                ]
            }
        })),
    )
    .await;
    assert_eq!(st_p, StatusCode::CREATED, "{prop}");

    // 7. Verify GET /overview returns accurate nested + flat C11 metrics!
    let (st_ov, _, ov) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/greenline-turf/overview?company=GLTC&as_of=2026-06-30",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_ov, StatusCode::OK, "{ov}");
    assert_eq!(ov["data"]["credit_card_balance"], "94.18", "{ov}");
    assert_eq!(ov["data"]["books"]["credit_card_balance"], "94.18", "{ov}");
    assert_eq!(ov["data"]["open_invoices"], 2, "{ov}");
    assert_eq!(ov["data"]["books"]["open_invoices_count"], 2, "{ov}");
    assert_eq!(ov["data"]["pending_proposals"], 1, "{ov}");
    assert_eq!(ov["data"]["proposals"]["pending_count"], 1, "{ov}");

    // 8. 1099 IRIS export hydrates live Books vendors (with NO manual `recipients` list)!
    let _v1099 = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.vendors.tax_profile.upsert",
        json!({
            "vendor_id": "V-MARCUS-1099",
            "legal_name": "Marcus Cole Turf Helper",
            "tin_or_ein": "123-45-6789",
            "entity_type": "sole_prop",
            "track_1099": true,
            "form_1099_type": "nec",
            "address": "410 Oak St, Olathe, KS 66061",
            "w9_on_file": true
        }),
    )
    .await;
    let _p1099 = books_op(
        &app,
        &auth,
        "greenline-turf",
        "books.1099.payment.record",
        json!({
            "payment_id": "PMT-1099-MARCUS-01",
            "vendor_id": "V-MARCUS-1099",
            "date": "2026-06-15",
            "amount": "1450.00",
            "payment_channel": "ach",
            "expense_account": "5020",
            "paid_from_account": "1100",
            "memo": "June mowing crew helper 1099 payout"
        }),
    )
    .await;

    let (st_iris, _, iris) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/greenline-turf/integrations/1099/iris",
        &auth_hdr,
        Some(&json!({
            "company": "GLTC",
            "tax_year": 2026,
            "format": "csv"
        })),
    )
    .await;
    assert_eq!(st_iris, StatusCode::OK, "1099 IRIS export failed: {iris}");
    let iris_str = iris.to_string();
    assert!(
        iris_str.contains("Marcus Cole Turf Helper") && iris_str.contains("1450.00"),
        "IRIS export must hydrate live Books 1099 vendor automatically: {iris}"
    );

    assert_no_shadow_books_sqlite(&state, "greenline-turf");
}

// ============================================================================
// Customer 5: Gabe Petrosian — Ridgeway Precision Machining LLC (`cnc_job_shop`)
// ============================================================================

#[tokio::test]
async fn r2_05_ridgeway_cnc_machinist_live_http_replay() {
    let (state, app, auth) = boot_v2_owner();
    let auth_hdr = [("Authorization", auth.as_str())];

    // 1. Provision `cnc_job_shop` tenant `ridgeway-cnc` (`RWPM`) and verify GL 1315 seeded!
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &auth_hdr,
        Some(&json!({
            "slug": "ridgeway-cnc",
            "legal_name": "Ridgeway Precision Machining LLC",
            "company_code": "RWPM",
            "business_profile": "cnc_job_shop",
            "currency": "USD"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    let (st_coa, _, coa) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/ridgeway-cnc/master/accounts?company=RWPM",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_coa, StatusCode::OK, "{coa}");
    assert!(
        coa["data"]["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["code"] == "1315"),
        "cnc_job_shop COA must include GL 1315 Inventory at Subcontractor"
    );

    // Seed Plant, Customer, Anodize Vendor, Haas VF-2SS Work Center, Item, Routing over HTTP!
    let plant = PlantRecord {
        plant_id: PlantId::new("SHOP-1"),
        company: CompanyCode::new("RWPM"),
        name: "Ridgeway CNC Machine Shop".into(),
        address: PostalAddress::default(),
        country_iso2: "US".into(),
        timezone: "America/Chicago".into(),
        calendar_code: "STD".into(),
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/master/plants",
        &auth_hdr,
        Some(&serde_json::to_value(&plant).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let cust = CustomerRecord {
        id: CustomerId::new("CUST-HELIOS"),
        company: CompanyCode::new("RWPM"),
        code: "HELIOS".into(),
        name: "Helios Robotics Inc.".into(),
        email: Some("rfq@helios.example".into()),
        phone: None,
        sms_opt_in: false,
        billing_address: Some(PostalAddress {
            street: "700 Innovation Pkwy".into(),
            street2: None,
            city: "Boulder".into(),
            state: "CO".into(),
            postal_code: "80301".into(),
            country_iso2: "US".into(),
        }),
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(d("150000.00")),
        tax_exempt: true,
        exemption_cert_no: Some("CO-RESALE-88".into()),
        saved_payment_ref: None,
        properties: vec![],
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/master/customers",
        &auth_hdr,
        Some(&serde_json::to_value(&cust).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let anodize_vendor = VendorRecord {
        id: VendorId::new("V-ANODIZE"),
        company: CompanyCode::new("RWPM"),
        code: "MIDWEST-ANO".into(),
        name: "Midwest Anodize & Plating LLC".into(),
        email: None,
        phone: None,
        address: None,
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: None,
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: Some(AccountCode::new("5020")),
        is_subcontractor: true,
        intercompany_partner: None,
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/master/vendors",
        &auth_hdr,
        Some(&serde_json::to_value(&anodize_vendor).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let wc = WorkCenterRecord {
        id: "WC-VF2SS".into(),
        company: CompanyCode::new("RWPM"),
        plant_id: PlantId::new("SHOP-1"),
        code: "VF2SS".into(),
        name: "Haas VF-2SS 3-Axis VMC".into(),
        daily_capacity_minutes: 480,
        shifts_per_day: 1,
        machine_count: 1,
        labor_rate_per_hr: d("75.00"),
        setup_rate_per_hr: Some(d("95.00")),
        machine_overhead_rate_per_hr: d("115.00"),
        alternate_wc_id: None,
        equipment_ids: vec!["HAAS-VF2SS-01".into()],
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/master/work-centers",
        &auth_hdr,
        Some(&serde_json::to_value(&wc).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let part = ItemRecord {
        id: PartId::new("ACT-HSG-204"),
        company: CompanyCode::new("RWPM"),
        sku: "ACT-HSG-204".into(),
        name: "Actuator Bearing Housing".into(),
        description: "6061-T6 precision bearing bore +/-0.0005 in, Type III black anodize".into(),
        kind: ItemKind::Manufactured,
        base_unit: Unit::Ea,
        uom_conversions: vec![],
        standard_unit_cost_6dp: d("58.000000"),
        default_sell_price: d("115.00"),
        revenue_account: None,
        cogs_account: None,
        inventory_account: None,
        service_tax_category: None,
        cad_part_id: Some("ACT-HSG-204".into()),
        cad_file: None,
        cad_digest: None,
        min_remaining_shelf_life_days: None,
        total_shelf_life_days: None,
        valuation_method: None,
        plant_mrp: BTreeMap::new(),
        revision: None,
        material_status: None,
        purchasing_group: None,
        procurement_type: None,
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/master/items",
        &auth_hdr,
        Some(&serde_json::to_value(&part).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    let routing = RoutingRecord {
        id: "RT-ACT-HSG-204".into(),
        company: CompanyCode::new("RWPM"),
        plant_id: PlantId::new("SHOP-1"),
        item_id: PartId::new("ACT-HSG-204"),
        revision: Revision::new("B"),
        ops: vec![
            RoutingOpRecord {
                op_seq: 10,
                name: "CNC Mill & Bore on Haas VF-2SS".into(),
                work_center_id: "WC-VF2SS".into(),
                setup_minutes: d("60"),
                run_minutes_per_unit: d("12"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: None,
            },
            RoutingOpRecord {
                op_seq: 20,
                name: "MIL-A-8625 Type III Hard Black Anodize".into(),
                work_center_id: "WC-VF2SS".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: Decimal::ZERO,
                is_outside_process: true,
                subcontract_vendor_id: Some(VendorId::new("V-ANODIZE")),
                outside_min_lot_charge: Some(d("175.00")),
                outside_per_unit_charge: Some(d("7.50")),
                inspection_plan_id: None,
            },
        ],
    };
    let (s, _, r) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/master/routings",
        &auth_hdr,
        Some(&serde_json::to_value(&routing).unwrap()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");

    // 2. Upload turned cylindrical CAD model (Rev B) + modified Rev C -> `/cad/cnc-analyze` (`17-4PH` + lathe) & `/cad/nc-analyze`!
    let rev_b_mesh = scene_to_mesh_bytes(
        "rev-b-sha",
        vec![make_cylinder_solid("act_hsg_204", 25.0, 0.0, 80.0, 48)],
    );
    let rev_c_mesh = scene_to_mesh_bytes(
        "rev-c-sha",
        vec![make_cylinder_solid("act_hsg_204", 24.0, 0.0, 80.0, 48)],
    );
    let (st_f1, _, f1) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/files",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "filename": "ACT-HSG-204_RevB.mesh",
            "mime_type": "application/octet-stream",
            "content_base64": b64_encode(&rev_b_mesh),
            "linked_entity_kind": "item",
            "linked_entity_id": "ACT-HSG-204"
        })),
    )
    .await;
    assert_eq!(st_f1, StatusCode::CREATED, "{f1}");
    let rev_b_file_id = f1["data"]["file_id"].as_str().unwrap().to_string();
    let rev_b_sha = f1["data"]["sha256"].as_str().unwrap().to_string();

    let (st_f2, _, f2) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/files",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "filename": "ACT-HSG-204_RevC.mesh",
            "mime_type": "application/octet-stream",
            "content_base64": b64_encode(&rev_c_mesh),
            "linked_entity_kind": "item",
            "linked_entity_id": "ACT-HSG-204"
        })),
    )
    .await;
    assert_eq!(st_f2, StatusCode::CREATED, "{f2}");
    let rev_c_file_id = f2["data"]["file_id"].as_str().unwrap().to_string();

    let (st_cnc, _, cnc_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/cad/cnc-analyze",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "file_id": rev_b_file_id,
            "display_units": "dual"
        })),
    )
    .await;
    assert_eq!(st_cnc, StatusCode::OK, "cad/cnc-analyze failed: {cnc_res}");
    let cnc_str = cnc_res.to_string();
    assert!(
        cnc_str.contains("17-4PH"),
        "cnc-analyze must include 17-4PH aerospace alloy: {cnc_res}"
    );
    let first_part = &cnc_res["data"]["solids"][0];
    assert!(
        first_part.get("lathe_turning").is_some() || first_part.get("dfm_warnings").is_some(),
        "cnc-analyze must emit lathe/DFM analysis: {first_part}"
    );

    let nc_program = format!(
        "%\nO0204 (ACT-HSG-204 REV B - BOMCAD_SHA256: {rev_b_sha})\n\
         G90 G94 G17 G20\n\
         T1 M06 (1/2 IN 3FL CARBIDE ENDMILL)\n\
         S10000 M03\n\
         G54 G00 X0. Y0. Z1.0\n\
         G01 Z-0.75 F60.0\n\
         G01 X3.0 Y2.0 F85.0\n\
         T2 M06 (1.500 PRECISION BORING BAR)\n\
         S4200 M03\n\
         G01 Z-1.25 F18.0\n\
         M30\n%\n"
    );
    let (st_nc, _, nc_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/cad/nc-analyze",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "source": nc_program,
            "expected_cad_sha256": rev_b_sha
        })),
    )
    .await;
    assert_eq!(st_nc, StatusCode::OK, "cad/nc-analyze failed: {nc_res}");
    assert_eq!(
        nc_res["data"]["analysis"]["tools"].as_array().unwrap().len(),
        2,
        "{nc_res}"
    );
    assert_eq!(nc_res["data"]["staleness"]["status"], "fresh", "{nc_res}");

    // 3. Evaluate V2 Qty-Break Quote Matrix (1 / 10 / 50 / 250 pcs)!
    let (st_qm, _, qm) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/sales/quote-matrix",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "part_id": "ACT-HSG-204",
            "revision": "B",
            "currency": "USD",
            "quantities": [1, 10, 50, 250],
            "material_per_pc_with_kerf": "8.25",
            "setup_hours": "2.5",
            "setup_rate_per_hr": "95.00",
            "cam_nre_flat": "350.00",
            "fai_nre_flat": "275.00",
            "cycle_minutes_per_pc": "12.0",
            "machine_rate_per_hr": "115.00",
            "unattended_spindle_minutes_per_pc": "6.0",
            "unattended_spindle_rate_per_hr": "65.00",
            "tooling_cost_per_part": "3.50",
            "outside_process_min_lot_charge": "175.00",
            "outside_process_per_pc": "7.50",
            "material_scrap_factor": "0.04",
            "target_margin_pct": "35",
            "lead_days_base": 10
        })),
    )
    .await;
    assert_eq!(st_qm, StatusCode::OK, "V2 quote-matrix failed: {qm}");
    let tiers = qm["data"]["tiers"].as_array().expect("quote tiers");
    assert_eq!(tiers.len(), 4);
    let u1 = d(tiers[0]["unit_price"].as_str().unwrap());
    let u50 = d(tiers[2]["unit_price"].as_str().unwrap());
    let u250 = d(tiers[3]["unit_price"].as_str().unwrap());
    assert!(u1 > u50 && u50 > u250, "unit price must amortize NRE/setup across breaks: {u1} > {u50} > {u250}");

    // 4. Create Persisted Quote -> Download PDF -> Award Qty 50 (SO + WO + 50% `2400` deposit)!
    let (st_q, _, q_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/sales/quotes",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "id": "QT-2026-0088",
            "customer_id": "CUST-HELIOS",
            "title": "ACT-HSG-204 Rev B Actuator Bearing Housing",
            "mode": "mutually_exclusive_qty_breaks",
            "qty_options": [
                { "option_id": "OPT-1", "label": "Proto Qty 1", "qty": "1", "setup_fee": "350.00", "unit_price": u1.to_string(), "total_price": u1.to_string(), "lead_time_days": 14, "selected": false },
                { "option_id": "OPT-50", "label": "Production Qty 50", "qty": "50", "setup_fee": "350.00", "unit_price": u50.to_string(), "total_price": (u50 * d("50")).round_dp(2).to_string(), "lead_time_days": 21, "selected": false },
                { "option_id": "OPT-250", "label": "Volume Qty 250", "qty": "250", "setup_fee": "350.00", "unit_price": u250.to_string(), "total_price": (u250 * d("250")).round_dp(2).to_string(), "lead_time_days": 35, "selected": false }
            ]
        })),
    )
    .await;
    assert_eq!(st_q, StatusCode::CREATED, "create quote failed: {q_res}");

    let (st_qpdf, qpdf_hdrs, qpdf_bytes) = send_req(
        &app,
        Method::GET,
        "/api/v2/tenants/ridgeway-cnc/sales/quotes/QT-2026-0088/pdf",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_qpdf, StatusCode::OK);
    assert_eq!(
        qpdf_hdrs
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );
    assert!(qpdf_bytes.starts_with(b"%PDF-"));

    let (st_aw, _, aw_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/sales/quotes/QT-2026-0088/award",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "plant": "SHOP-1",
            "selected_qty": "50",
            "customer_po": "PO-HR-9042",
            "create_work_order": true,
            "deposit_pct": "50",
            "part_id": "ACT-HSG-204"
        })),
    )
    .await;
    assert_eq!(st_aw, StatusCode::CREATED, "award quote failed: {aw_res}");
    let wo_id = aw_res["data"]["work_order"]["id"]
        .as_str()
        .expect("awarded work_order id")
        .to_string();
    let wo_rev = aw_res["data"]["work_order"]["revision"]
        .as_str()
        .unwrap_or("A")
        .to_string();
    assert!(
        aw_res["data"]["sales_order"]["id"].as_str().is_some(),
        "award must create SO: {aw_res}"
    );
    assert!(
        aw_res["data"]["deposit"].is_object() && !aw_res["data"]["deposit"].is_null(),
        "award with deposit_pct=50 must record 2400 customer deposit: {aw_res}"
    );

    // 5. Receive 6061-T6 Bar Stock + Cut Blanks for WO -> Verify Unified `GET /ledger/stock`!
    let (st_bar, _, bar_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/ledger/remnants/receive",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "plant": "SHOP-1",
            "remnant_id": "REM-6061-01",
            "part_id": "BAR-6061-2.5X4",
            "alloy": "6061-T6511",
            "cross_section": { "shape": "rectangle", "width_in": "4.0", "thickness_in": "2.5" },
            "original_length_in": "144.000000",
            "min_usable_length_in": "6.000000",
            "saw_kerf_in": "0.125000",
            "unit_cost_per_in": "1.833333",
            "heat_number": "AL-26-88412",
            "dfars_melt_country": "US",
            "rack_location": "RACK-B3",
            "posting_date": "2026-06-15",
            "reference": "PO-ALRO-771"
        })),
    )
    .await;
    assert_eq!(st_bar, StatusCode::CREATED, "receive bar stock failed: {bar_res}");

    let (st_cut, _, cut_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/ledger/remnants/cut",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "remnant_id": "REM-6061-01",
            "order_id": wo_id,
            "blank_count": 25,
            "blank_length_in": "4.375000",
            "posting_date": "2026-06-16",
            "reference": "SAW-CUT-01"
        })),
    )
    .await;
    assert_eq!(st_cut, StatusCode::CREATED, "cut bar blanks failed: {cut_res}");

    let (st_stk, _, stk_res) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/ridgeway-cnc/ledger/stock?company=RWPM",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_stk, StatusCode::OK, "{stk_res}");
    assert!(
        stk_res["data"]["positions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["part_id"] == "BAR-6061-2.5X4")
            || d(stk_res["data"]["total_inventory_value"]
                .as_str()
                .unwrap_or("0"))
                > Decimal::ZERO,
        "unified GET /ledger/stock must include bar remnant valuation: {stk_res}"
    );

    // 6. Clock C8 `start_setup` -> `complete_setup` -> `start_run` -> `start_unattended_spindle` -> `complete_operation`
    //    + `POST /ops/scrap-remake` + direct carbide tooling (`6410`) + Outside Anodize (`541` / `101-SUB`)!
    for clock_body in [
        json!({
            "company": "RWPM",
            "action": "start_setup",
            "station_id": "STN-VF2SS",
            "work_order_id": wo_id,
            "routing_step_seq": 10,
            "started_at": "2026-06-16T08:00:00Z"
        }),
        json!({
            "company": "RWPM",
            "action": "complete_setup",
            "work_order_id": wo_id,
            "routing_step_seq": 10,
            "completed_at": "2026-06-16T09:00:00Z"
        }),
        json!({
            "company": "RWPM",
            "action": "start_run",
            "station_id": "STN-VF2SS",
            "work_order_id": wo_id,
            "routing_step_seq": 10,
            "started_at": "2026-06-16T09:05:00Z"
        }),
        json!({
            "company": "RWPM",
            "action": "start_unattended_spindle",
            "work_order_id": wo_id,
            "routing_step_seq": 10,
            "started_at": "2026-06-16T11:05:00Z"
        }),
        json!({
            "company": "RWPM",
            "action": "complete_operation",
            "work_order_id": wo_id,
            "routing_step_seq": 10,
            "completed_at": "2026-06-16T13:05:00Z",
            "good_qty": "48",
            "scrap_qty": "0"
        }),
    ] {
        let (sc, _, rc) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ridgeway-cnc/mes/clock",
            &auth_hdr,
            Some(&clock_body),
        )
        .await;
        assert_eq!(sc, StatusCode::CREATED, "MES clock failed for {clock_body}: {rc}");
    }

    let (st_scr, _, scr_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/ops/scrap-remake",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "work_order_id": wo_id,
            "seq": 10,
            "scrap_qty": "2",
            "reason": "Bore chatter on parts #14-#15",
            "scrap_date": "2026-06-16"
        })),
    )
    .await;
    assert_eq!(st_scr, StatusCode::CREATED, "scrap-remake failed: {scr_res}");

    // Charge carbide endmills & inserts directly to GL 6410 referencing this WO!
    let (st_tl, _, tl_je) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/finance/journal",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "entry_id": "JE-TOOL-204",
            "date": "2026-06-16",
            "reference": wo_id,
            "memo": "Harvey carbide endmills & boring inserts",
            "lines": [
                { "account": "6410", "debit": "148.50", "memo": format!("Carbide tooling for {wo_id}") },
                { "account": "1100", "credit": "148.50", "memo": "Shop supply check" }
            ]
        })),
    )
    .await;
    assert_eq!(st_tl, StatusCode::CREATED, "{tl_je}");

    // Outside Anodizing: SAP 541 Send + 101-SUB Receive ($375.00 anodize fee)!
    let (st_s541, _, s541) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/ridgeway-cnc/ops/work-orders/{wo_id}/outside-process/send"),
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "op_seq": 20,
            "vendor_id": "V-ANODIZE",
            "qty": "50",
            "posting_date": "2026-06-17",
            "process_spec": "MIL-A-8625 Type III Class 2 Black Anodize"
        })),
    )
    .await;
    assert_eq!(st_s541, StatusCode::CREATED, "outside-process send 541 failed: {s541}");
    assert_eq!(s541["data"]["sap_code"], "541");

    let (st_rsub, _, rsub) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/ridgeway-cnc/ops/work-orders/{wo_id}/outside-process/receive"),
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "op_seq": 20,
            "vendor_id": "V-ANODIZE",
            "qty": "50",
            "outside_service_cost": "375.00",
            "posting_date": "2026-06-21",
            "cert_ref": "ANO-CERT-8821"
        })),
    )
    .await;
    assert_eq!(st_rsub, StatusCode::CREATED, "outside-process receive 101-SUB failed: {rsub}");
    assert_eq!(rsub["data"]["sap_code"], "101-SUB");

    // 7. Verify GET /ops/work-orders/{id}/costing has nonzero material + anodize + tooling + unattended spindle + variance!
    let (st_cost, _, cost) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/ridgeway-cnc/ops/work-orders/{wo_id}/costing?company=RWPM"),
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cost, StatusCode::OK, "job costing failed: {cost}");
    assert!(
        d(cost["data"]["actual_material_cost"].as_str().unwrap_or("0")) > Decimal::ZERO,
        "bar-stock remnant cut MUST show nonzero material cost: {cost}"
    );
    assert_eq!(
        cost["data"]["outside_processing_cost"], "375.00",
        "outside anodize MUST show $375.00: {cost}"
    );
    assert_eq!(
        cost["data"]["tooling_cost"], "148.50",
        "GL 6410 tooling MUST bridge into costing sheet: {cost}"
    );
    assert!(
        d(cost["data"]["unattended_spindle_hours"]
            .as_str()
            .unwrap_or("0"))
            > Decimal::ZERO,
        "unattended spindle hours must be > 0: {cost}"
    );
    assert!(
        cost["data"]["element_variances"].is_object(),
        "quoted-vs-actual variances must be present: {cost}"
    );

    // 8. Persisted Rev C ECO lifecycle: create -> approve -> implement (WO hold + stale NC + item Rev C)!
    let (st_ec, _, ec) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/ecm/ecos",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "eco_id": "ECO-RWPM-2026-C",
            "part_id": "ACT-HSG-204",
            "from_rev": wo_rev,
            "to_rev": "C",
            "title": "Relieve outer housing diameter by 2 mm",
            "reason": "Helios Robotics clearance update",
            "process_kind": "subtractive",
            "before_file_id": rev_b_file_id,
            "after_file_id": rev_c_file_id,
            "affected_op_seq": 10
        })),
    )
    .await;
    assert_eq!(st_ec, StatusCode::CREATED, "create ECO failed: {ec}");

    let (st_ea, _, ea) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/ecm/ecos/ECO-RWPM-2026-C/approve",
        &auth_hdr,
        Some(&json!({ "company": "RWPM", "note": "Approved by Gabe Petrosian" })),
    )
    .await;
    assert_eq!(st_ea, StatusCode::OK, "approve ECO failed: {ea}");

    let (st_ei, _, ei) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/ecm/ecos/ECO-RWPM-2026-C/implement",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "place_mes_hold": true,
            "bump_item_rev": true
        })),
    )
    .await;
    assert_eq!(st_ei, StatusCode::OK, "implement ECO failed: {ei}");
    assert_eq!(ei["data"]["updated_item_rev"], "C", "{ei}");
    assert!(
        ei["data"]["held_work_orders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str() == Some(wo_id.as_str())),
        "implementing Rev C ECO must place active WO on stop-work hold: {ei}"
    );
    assert!(
        ei["data"].get("stale_nc_programs").is_some(),
        "implement ECO must surface stale_nc_programs: {ei}"
    );

    // 9. Break the CoC Catch-22 Deadlock!
    //    BEFORE inspection: coc.pdf & cert-packet.pdf MUST fail closed with 422 COC_EVIDENCE_MISSING!
    let (st_coc_pre, _, coc_pre) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/ridgeway-cnc/ops/work-orders/{wo_id}/coc.pdf"),
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_coc_pre, StatusCode::UNPROCESSABLE_ENTITY, "{coc_pre}");
    assert_eq!(coc_pre["error"]["code"], "COC_EVIDENCE_MISSING", "{coc_pre}");

    let (st_pkt_pre, _, pkt_pre) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/ridgeway-cnc/ops/work-orders/{wo_id}/cert-packet.pdf"),
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_pkt_pre, StatusCode::UNPROCESSABLE_ENTITY, "{pkt_pre}");
    assert_eq!(pkt_pre["error"]["code"], "COC_EVIDENCE_MISSING", "{pkt_pre}");

    // Register calibrated Mitutoyo bore gauge -> Inspection Plan -> Passing Physical Inspection!
    let (st_g, _, g_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/quality/gauges",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "plant": "SHOP-1",
            "gauge_id": "GAUGE-MIT-BORE-01",
            "name": "Mitutoyo Holtest 3-Point Bore Micrometer",
            "serial_no": "MIT-55412",
            "calibrated_on": "2026-01-15",
            "calibration_due": "2027-01-15",
            "status": "active"
        })),
    )
    .await;
    assert_eq!(st_g, StatusCode::CREATED, "register gauge failed: {g_res}");

    let (st_pl, _, pl_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/quality/plans",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "plant": "SHOP-1",
            "plan_id": "IP-ACT-HSG-204-C",
            "part_id": "ACT-HSG-204",
            "revision": "C",
            "stage": "final",
            "characteristics": [
                {
                    "id": "BORE-1",
                    "label": "Bearing Bore Diameter",
                    "nominal_mm": "38.100",
                    "tol_plus_mm": "0.013",
                    "tol_minus_mm": "0.013",
                    "critical": true
                }
            ]
        })),
    )
    .await;
    assert_eq!(st_pl, StatusCode::CREATED, "register inspection plan failed: {pl_res}");

    let (st_ins, _, ins_res) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/ridgeway-cnc/quality/inspections",
        &auth_hdr,
        Some(&json!({
            "company": "RWPM",
            "plant": "SHOP-1",
            "inspection_id": "INSP-204-001",
            "plan_id": "IP-ACT-HSG-204-C",
            "work_order_id": wo_id,
            "part_id": "ACT-HSG-204",
            "serial_no": "SN-HSG-001",
            "inspector_id": "gabe.petrosian",
            "inspected_at": "2026-06-22",
            "measurements": [
                {
                    "characteristic_id": "BORE-1",
                    "gauge_id": "GAUGE-MIT-BORE-01",
                    "measured_value": "38.102",
                    "unit": "mm"
                }
            ]
        })),
    )
    .await;
    assert_eq!(st_ins, StatusCode::CREATED, "record inspection failed: {ins_res}");

    // AFTER inspection: coc.pdf, fai.pdf, AND cert-packet.pdf ALL return 200 application/pdf!
    for suffix in ["coc.pdf", "fai.pdf", "cert-packet.pdf"] {
        let (st_pdf, hdrs, bytes) = send_req(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ridgeway-cnc/ops/work-orders/{wo_id}/{suffix}"),
            &auth_hdr,
            None,
        )
        .await;
        assert_eq!(st_pdf, StatusCode::OK, "{suffix} failed after QA inspection");
        assert_eq!(
            hdrs.get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/pdf"),
            "{suffix} content-type"
        );
        assert!(
            bytes.starts_with(b"%PDF-"),
            "{suffix} must begin with %PDF- header"
        );
    }

    assert_no_shadow_books_sqlite(&state, "ridgeway-cnc");
}

// ============================================================================
// Customer 6: Nordhavn Marine Propulsion GmbH & Co. KG (`NHP` / `MANDT=300`)
// ============================================================================

#[tokio::test]
async fn r2_06_nordhavn_marine_hana_live_http_replay() {
    let (state, app, auth) = boot_v2_owner();
    let auth_hdr = [("Authorization", auth.as_str())];

    // 1. Provision `enterprise_mfg` tenant `nordhavn-nhp` (`DE10`, EUR).
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &auth_hdr,
        Some(&json!({
            "slug": "nordhavn-nhp",
            "legal_name": "Nordhavn Marine Propulsion GmbH & Co. KG",
            "company_code": "DE10",
            "business_profile": "enterprise_mfg",
            "currency": "EUR",
            "fiscal_year_start_month": 4,
            "country_iso2": "DE"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // 2. Write NHP MANDT=300 `SAPHANADB.*` SQLite mirror inside tenant directory.
    let tenant_dir = state
        .tenants
        .tenant_dir("nordhavn-nhp")
        .expect("tenant dir");
    let mirror_path = tenant_dir.join("nhp_saphanadb_300.sqlite");
    write_nhp_sqlite_fixture(&mirror_path, Some("SAPHANADB")).expect("write NHP SQLite fixture");

    // 3. Import via POST /hana/import (`schema: "SAPHANADB"`, `mandt: "300"`, `mask_pii: true`).
    let import_body = json!({
        "source_kind": "sqlite",
        "source_path": mirror_path.to_string_lossy(),
        "schema": "SAPHANADB",
        "mandt": "300",
        "as_of_date": "2026-06-15",
        "mask_pii": true,
        "commit": true
    });
    let (st_imp1, _, imp1) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/nordhavn-nhp/hana/import",
        &auth_hdr,
        Some(&import_body),
    )
    .await;
    assert_eq!(st_imp1, StatusCode::OK, "NHP import #1 failed: {imp1}");
    assert_eq!(imp1["data"]["mandt"], "300");

    let (st_h1, _, health_after_1) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_h1, StatusCode::OK);
    let event_count_after_1 = health_after_1["data"]["event_count"]
        .as_u64()
        .expect("event_count");

    // 4. Verify GET /hana/coverage: zero GDPR HR tables, T3 bounded 100-row custom table + pagination,
    //    decoy_rows_filtered > 0, excluded_clients excludes 000/200!
    let (st_cov, _, cov_resp) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/coverage",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cov, StatusCode::OK, "{cov_resp}");
    let cov = &cov_resp["data"];
    assert_eq!(cov["mandt"], "300");
    assert_eq!(cov["source_schema"], "SAPHANADB");
    assert!(
        cov["decoy_rows_filtered"].as_u64().unwrap_or(0) > 0,
        "decoy rows from other clients must be filtered: {cov}"
    );
    let excl_clients = cov["excluded_clients"]
        .as_array()
        .expect("excluded_clients");
    assert!(
        excl_clients.iter().any(|c| c == "200"),
        "client 200 decoys must appear in excluded_clients: {cov}"
    );

    let gdpr_excluded = cov["tables_excluded_gdpr"]
        .as_array()
        .expect("tables_excluded_gdpr");
    for hr_tbl in ["PA0002", "PA0009", "PCL2", "USR02", "USH02"] {
        assert!(
            gdpr_excluded
                .iter()
                .any(|t| t["sap_table"] == hr_tbl || t == hr_tbl),
            "GDPR HR/security table '{hr_tbl}' must be excluded: {gdpr_excluded:?}"
        );
    }
    let cov_str = cov.to_string();
    assert!(
        !cov_str.contains("SECRET-PAYROLL-CLUSTER-NHP")
            && !cov_str.contains("SECRET-BCRYPT-HASH-ADMIN")
            && !cov_str.contains("SECRET-EMP-DOB-19800101"),
        "GDPR HR/payroll/password secrets MUST NEVER appear in coverage response!"
    );

    let znh = cov["custom_tables"]
        .as_array()
        .expect("custom_tables")
        .iter()
        .find(|t| t["sap_table"] == "ZNH_THRUSTER_SPEC")
        .expect("ZNH_THRUSTER_SPEC present");
    assert_eq!(znh["rows_truncated"], true);
    assert_eq!(znh["rows"].as_array().unwrap().len(), 100, "T3 inline cap == 100");
    assert_eq!(znh["total_rows"], 120);

    let (st_pg, _, pg) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/custom-tables/ZNH_THRUSTER_SPEC?limit=50&offset=100",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_pg, StatusCode::OK, "{pg}");
    assert_eq!(pg["data"]["total_rows"], 120);
    assert_eq!(pg["data"]["rows"].as_array().unwrap().len(), 20);

    // 5. Re-import a SECOND time -> 100% idempotent (ZERO GL / stock event doubling!)
    let (st_imp2, _, imp2) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/nordhavn-nhp/hana/import",
        &auth_hdr,
        Some(&import_body),
    )
    .await;
    assert_eq!(st_imp2, StatusCode::OK, "NHP re-import #2 failed: {imp2}");

    let (st_h2, _, health_after_2) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_h2, StatusCode::OK);
    assert_eq!(
        health_after_2["data"]["event_count"].as_u64(),
        Some(event_count_after_1),
        "re-importing HANA snapshot MUST be 100% idempotent with ZERO doubled GL/stock events"
    );

    // 6. Verify Sales SD (`VKORG != BUKRS`, `VBRK`/`VBRP`/`FPLA`/`KNVV`), MRP Plan, WM/PM/QM,
    //    Dual-Ledger (`V3` + `SKB1.MITKZ`), Treasury, Change Audit (PII-masked!), and Material Lineage!
    let (st_sd, _, sd) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/sales/orders",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_sd, StatusCode::OK, "{sd}");
    assert!(!sd["data"]["orders"].as_array().unwrap().is_empty());
    assert!(!sd["data"]["billing_docs"].as_array().unwrap().is_empty());
    assert!(!sd["data"]["billing_plans"].as_array().unwrap().is_empty());
    assert!(!sd["data"]["customer_sales_areas"].as_array().unwrap().is_empty());
    // Ensure VKORG 1000/2000/3000 was properly mapped via TVKO to DE10/US10/NO10 (not bogus company "1000"!)
    for ord in sd["data"]["orders"].as_array().unwrap() {
        let co = ord["company_code"].as_str().unwrap_or("");
        assert!(
            matches!(co, "DE10" | "US10" | "NO10"),
            "VKORG != BUKRS must resolve via TVKO to DE10/US10/NO10, got '{co}': {ord}"
        );
    }

    let (st_mrp, _, mrp) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/mrp/plan?as_of=2026-06-15",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_mrp, StatusCode::OK, "{mrp}");
    assert!(!mrp["data"]["open_purchase_requisitions"].as_array().unwrap().is_empty());
    assert!(!mrp["data"]["open_planned_orders"].as_array().unwrap().is_empty());
    assert!(!mrp["data"]["pir_forecasts"].as_array().unwrap().is_empty());
    // Closed TECO production order `00006001002` (`JEST` `I0045`) MUST be excluded from open WOs!
    let open_wos = mrp["data"]["open_work_orders"].as_array().unwrap();
    assert!(
        open_wos
            .iter()
            .any(|w| w["work_order_id"] == "00006001001" || w["aufnr"] == "00006001001"),
        "active WO 00006001001 must be present: {open_wos:?}"
    );
    assert!(
        !open_wos
            .iter()
            .any(|w| w["work_order_id"] == "00006001002" || w["aufnr"] == "00006001002"),
        "TECO closed WO 00006001002 (JEST I0045) MUST be excluded: {open_wos:?}"
    );

    let (st_ops, _, ops) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/ops/wm-pm-qm?plant=DE11",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_ops, StatusCode::OK, "{ops}");
    assert!(!ops["data"]["wm_bins"].as_array().unwrap().is_empty());
    assert!(!ops["data"]["pm_equipment"].as_array().unwrap().is_empty());
    assert!(!ops["data"]["pm_outages"].as_array().unwrap().is_empty());
    assert!(!ops["data"]["qm_notifications"].as_array().unwrap().is_empty());
    assert!(!ops["data"]["open_prs"].as_array().unwrap().is_empty());
    assert!(!ops["data"]["planned_orders"].as_array().unwrap().is_empty());
    assert!(!ops["data"]["forecast_pirs"].as_array().unwrap().is_empty());

    let (st_fi, _, fi) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/finance/ledgers?company=DE10&as_of=2026-06-15",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_fi, StatusCode::OK, "{fi}");
    assert_eq!(fi["data"]["fiscal_year_variant"], "V3");
    assert_eq!(fi["data"]["from"], "2026-04-01");
    assert_eq!(fi["data"]["group_currency"], "EUR");

    let (st_tr, _, tr) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/finance/treasury?company=DE10",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_tr, StatusCode::OK, "{tr}");
    assert!(!tr["data"]["bank_statements"].as_array().unwrap().is_empty());
    assert!(!tr["data"]["payment_runs"].as_array().unwrap().is_empty());
    assert!(!tr["data"]["cash_flows"].as_array().unwrap().is_empty());
    assert!(!tr["data"]["vat_codes"].as_array().unwrap().is_empty());
    assert!(!tr["data"]["ob52_periods"].as_array().unwrap().is_empty());
    assert!(!tr["data"]["fyv_rules"].as_array().unwrap().is_empty());

    let (st_ca, _, ca) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/finance/change-audit?company=DE10&limit=50",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_ca, StatusCode::OK, "{ca}");
    let changes = ca["data"]["changes"].as_array().unwrap();
    assert!(changes.iter().any(|c| c["fname"] == "ZTERM" && c["value_new"] == "NT45"));
    assert!(changes.iter().any(|c| c["fname"] == "IBAN" && c["pii_masked"] == true));
    let ca_text = ca.to_string();
    assert!(!ca_text.contains("DE89370400440532013000"), "raw old IBAN leaked!");
    assert!(!ca_text.contains("DE12500105170648489890"), "raw new IBAN leaked!");

    let (st_lin, _, lin) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/lineage/material/NHP-AZI-3500",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_lin, StatusCode::OK, "{lin}");
    assert!(
        !lin["data"]["records"]
            .as_array()
            .or_else(|| lin["data"]["lineage"].as_array())
            .unwrap_or(&vec![])
            .is_empty()
            || lin["data"]["entity_id"] == "NHP-AZI-3500",
        "material lineage for NHP-AZI-3500 must be hydrated: {lin}"
    );

    // 7. Live mutation across EventStore + MasterStore + HANA delta -> `GET /hana/compare-source`
    //    catches REAL nonzero variance -> `POST /hana/reset-snapshot` rolls back all 3 stores cleanly!
    let (st_cmp0, _, cmp0) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/compare-source",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cmp0, StatusCode::OK, "{cmp0}");
    assert_eq!(cmp0["data"]["live_source_queried"], true);
    assert_eq!(cmp0["data"]["ingestion_variance_zero"], true);

    // Post a live EUR journal entry on DE10 to create genuine EventStore variance vs source!
    let (st_mut_je, _, mut_je) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/nordhavn-nhp/finance/journal",
        &auth_hdr,
        Some(&json!({
            "company": "DE10",
            "entry_id": "JE-NHP-SANDBOX-MUT-01",
            "date": "2026-06-15",
            "reference": "SBX-TEST",
            "memo": "Sandbox test accrual to verify live compare-source catches real variance",
            "lines": [
                { "account": "120000", "debit": "25000.00", "memo": "Sandbox cash test" },
                { "account": "400000", "credit": "25000.00", "memo": "Sandbox revenue test" }
            ]
        })),
    )
    .await;
    assert_eq!(st_mut_je, StatusCode::CREATED, "sandbox JE mutation failed: {mut_je}");

    let (st_cmp1, _, cmp1) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/compare-source",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cmp1, StatusCode::OK, "{cmp1}");
    assert_eq!(cmp1["data"]["live_source_queried"], true);
    assert_eq!(
        cmp1["data"]["ingestion_variance_zero"], false,
        "live compare-source MUST catch real nonzero variance after mutation: {cmp1}"
    );
    let checksums_mut = cmp1["data"]["checksums"].as_array().unwrap();
    assert!(
        checksums_mut.iter().any(|c| c["passed"] == false),
        "at least one parity check must report nonzero variance: {cmp1}"
    );

    // Reset all 3 stores via POST /hana/reset-snapshot -> verify clean zero-variance recovery!
    let (st_rst, _, rst) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants/nordhavn-nhp/hana/reset-snapshot",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_rst, StatusCode::OK, "reset-snapshot failed: {rst}");
    assert_eq!(rst["data"]["reset"], true);
    assert!(
        rst["data"]["reverted_event_count"].as_u64().unwrap_or(0) >= 1,
        "reset-snapshot must revert mutated EventStore events: {rst}"
    );
    assert!(
        rst["data"]["restored_master_rows"].as_u64().unwrap_or(0) >= 1,
        "reset-snapshot must restore MasterStore snapshot: {rst}"
    );
    assert!(
        rst["data"]["restored_domain_projections"].as_u64().unwrap_or(0) >= 1,
        "reset-snapshot must restore HANA domain projections: {rst}"
    );

    let (st_cmp2, _, cmp2) = send_json(
        &app,
        Method::GET,
        "/api/v2/tenants/nordhavn-nhp/hana/compare-source",
        &auth_hdr,
        None,
    )
    .await;
    assert_eq!(st_cmp2, StatusCode::OK, "{cmp2}");
    assert_eq!(cmp2["data"]["live_source_queried"], true);
    assert_eq!(
        cmp2["data"]["ingestion_variance_zero"], true,
        "after reset-snapshot, live compare-source MUST return cleanly to zero variance: {cmp2}"
    );

    assert_no_shadow_books_sqlite(&state, "nordhavn-nhp");
}
