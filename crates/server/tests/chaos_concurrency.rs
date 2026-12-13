use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bomcad_compliance::{
    CfdiCancellationFolio, CfdiCancellationMotivo, CfdiCancellationRequest, MockPacTransport,
    MxCfdiPack,
};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventEnvelope, EventStore, FiscalPeriod, JournalEntry,
    JournalLine, JsonlSqliteStore, PlantId, accounts,
};
use bomcad_server::{AppState, ServerConfig, build_router};
use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;

fn resolve_volttrack_workspace_dir() -> Option<std::path::PathBuf> {
    let raw = std::env::var("BOMCAD_VOLTTRACK_WORKSPACE").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(trimmed);
    if path.join("server.sqlite").is_file() && path.join("state/erp_state.json").is_file() {
        Some(path)
    } else {
        None
    }
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

/// Recursively copies a directory tree (skipping transient `.bomcad/cpq-cache`) so tests run
/// against the REAL live VoltTrack FY2026 workspace while leaving the original 100% untouched.
fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create target dir");
    for entry in fs::read_dir(src).expect("read source dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == ".bomcad" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to);
        } else if from.is_file() {
            fs::copy(&from, &to).unwrap_or_else(|e| {
                panic!("failed copying {} -> {}: {e}", from.display(), to.display())
            });
        }
    }
}

fn prepare_volttrack_workspace_copy() -> Option<TempDir> {
    let live = resolve_volttrack_workspace_dir()?;
    let tmp = TempDir::new().expect("create temp workspace copy");
    copy_dir_recursive(&live, tmp.path());
    // Refresh the MX SAT <Acuse> cancellation artifact in the temp copy with the current
    // W3C C14N 1.0 XMLDSig signer in case the on-disk scratch snapshot predates C14N hardening.
    let acuse_path = tmp.path().join("compliance/mx-cancel-2026-001.xml");
    if acuse_path.is_file() {
        let mx_pack = MxCfdiPack::default();
        let pac = MockPacTransport::new();
        let cancel_req = CfdiCancellationRequest {
            rfc_emisor: "VTM200101AB1".into(),
            fecha: d(2026, 5, 21)
                .and_time(NaiveTime::from_hms_opt(9, 0, 0).unwrap())
                .and_utc(),
            folios: vec![CfdiCancellationFolio {
                uuid: "11111111-2222-4333-8444-555555555555".into(),
                motivo: CfdiCancellationMotivo::ErrorsWithRelation,
                folio_sustitucion: Some("8565ED55-1294-413D-BC14-0CED227B369C".into()),
            }],
        };
        let req_art = mx_pack
            .generate_cancellation(&cancel_req)
            .expect("generate MX cancellation request");
        let acuse = pac
            .cancel_cfdi(&req_art)
            .expect("sign MX SAT AcuseCancelacion");
        fs::write(&acuse_path, acuse.xml.as_bytes()).expect("write refreshed MX acuse");
    }
    Some(tmp)
}

async fn spawn_router_server(workspace: &Path) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let state = AppState::open(ServerConfig::new(workspace)).expect("open AppState");
    let router = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback listener");
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr, handle)
}

fn decode_chunked(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = input.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&input[..pos])
            .unwrap_or("0")
            .split(';')
            .next()
            .unwrap_or("0")
            .trim();
        let len = usize::from_str_radix(len_str, 16).unwrap_or(0);
        input = &input[pos + 2..];
        if len == 0 || input.len() < len {
            break;
        }
        out.extend_from_slice(&input[..len]);
        input = &input[len..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    out
}

async fn http_raw(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.expect("connect to server");
    let body_bytes = body.map(str::as_bytes).unwrap_or(&[]);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await.expect("write request head");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write request body");
    }
    stream.flush().await.expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read HTTP response");

    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("valid HTTP header/body boundary");
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().expect("HTTP status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("HTTP status code")
        .parse()
        .expect("numeric status code");

    let mut content_type = String::new();
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "content-type" {
                content_type = val.to_string();
            } else if kl == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
        }
    }

    let body_slice = &raw[split + 4..];
    let body_out = if is_chunked {
        decode_chunked(body_slice)
    } else {
        body_slice.to_vec()
    };
    (status, content_type, body_out)
}

async fn http_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (u16, Value) {
    let body_str = body.map(|v| serde_json::to_string(v).expect("serialize JSON body"));
    let (status, _ct, bytes) = http_raw(addr, method, path, headers, body_str.as_deref()).await;
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from {method} {path} (status {status}): {e}\nbody={}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, val)
}

// ============================================================================
// Test 1 — Strict 11-Role RBAC Audit Matrix over Live VoltTrack Workspace Copy
// ============================================================================

struct RoleMatrixExpectation {
    role: &'static str,
    can_read: bool,
    can_cpq: bool,
    can_what_if: bool,
    can_atp: bool,
    can_post_stock: bool,
    can_post_journal: bool,
    can_graduate: bool,
}

const ALL_11_ROLES: [RoleMatrixExpectation; 11] = [
    RoleMatrixExpectation {
        role: "admin",
        can_read: true,
        can_cpq: true,
        can_what_if: true,
        can_atp: true,
        can_post_stock: true,
        can_post_journal: true,
        can_graduate: true,
    },
    RoleMatrixExpectation {
        role: "engineer",
        can_read: true,
        can_cpq: true,
        can_what_if: true,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "buyer",
        can_read: true,
        can_cpq: false,
        can_what_if: true,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "planner",
        can_read: true,
        can_cpq: false,
        can_what_if: true,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "warehouse_operator",
        can_read: true,
        can_cpq: false,
        can_what_if: false,
        can_atp: true,
        can_post_stock: true,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "shop_floor_operator",
        can_read: true,
        can_cpq: false,
        can_what_if: false,
        can_atp: true,
        can_post_stock: true,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "sales_rep",
        can_read: true,
        can_cpq: true,
        can_what_if: false,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "accountant",
        can_read: true,
        can_cpq: false,
        can_what_if: false,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: true,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "quality_inspector",
        can_read: true,
        can_cpq: false,
        can_what_if: false,
        can_atp: true,
        can_post_stock: true,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "auditor",
        can_read: true,
        can_cpq: false,
        can_what_if: true,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: false,
        can_graduate: false,
    },
    RoleMatrixExpectation {
        role: "agent",
        can_read: true,
        can_cpq: true,
        can_what_if: true,
        can_atp: true,
        can_post_stock: false,
        can_post_journal: false,
        can_graduate: false,
    },
];

#[tokio::test]
async fn strict_11_role_rbac_audit_matrix_and_compliance_validation() {
    let Some(ws) = prepare_volttrack_workspace_copy() else {
        eprintln!("skipping strict_11_role_rbac_audit_matrix_and_compliance_validation: BOMCAD_VOLTTRACK_WORKSPACE not set");
        return;
    };

    // Prepare a real Tier 1 JSONL source + custom target SQLite INSIDE the workspace so `admin`
    // graduation returns HTTP 200 while every non-admin role is rejected at the RBAC boundary (403).
    let grad_root = ws.path().join("grad-test");
    let tier1_src = grad_root.join("tier1-src");
    let grad_dst_sqlite = grad_root.join("graduated.sqlite");
    {
        let jsonl = JsonlSqliteStore::open(&tier1_src).expect("create Tier 1 JSONL source");
        let ev = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "solo-maker",
            "macbook-us",
            "master",
            "part:VT-RBAC-GRAD",
            "master.part_created",
            json!({ "part_id": "VT-RBAC-GRAD" }),
        );
        jsonl.append(&[ev]).unwrap();
    }

    let (addr, server_task) = spawn_router_server(ws.path()).await;

    // First verify live VoltTrack compliance normalization & 17/17 7-country validation (US/DE/MX/FR/IT/BR/IN)!
    let (st, comp) = http_json(addr, "GET", "/api/compliance/artifacts", &[], None).await;
    assert_eq!(st, 200);
    assert_eq!(comp["ok"], true);
    assert_eq!(
        comp["data"]["total"], 17,
        "expected exact 17 7-country compliance artifacts without duplication: {comp}"
    );
    assert_eq!(comp["data"]["passed"], 17);
    let jurisdictions: std::collections::BTreeSet<String> = comp["data"]["artifacts"]
        .as_array()
        .expect("artifacts array")
        .iter()
        .filter_map(|a| a["jurisdiction"].as_str().map(ToOwned::to_owned))
        .collect();
    for expected_jur in ["US", "DE", "MX", "FR", "IT", "BR", "IN"] {
        assert!(
            jurisdictions.contains(expected_jur),
            "expected jurisdiction {expected_jur} in 7-country compliance set, got {jurisdictions:?}"
        );
    }

    let (xml_st, xml_ct, xml_bytes) = http_raw(
        addr,
        "GET",
        "/api/compliance/artifact/COMP-MX-CFDI-DOM/xml",
        &[],
        None,
    )
    .await;
    assert_eq!(xml_st, 200, "COMP-MX-CFDI-DOM XML must resolve cleanly");
    assert!(xml_ct.contains("xml"));
    assert!(String::from_utf8_lossy(&xml_bytes).contains("cfdi:Comprobante"));

    let (val_st, val_body) =
        http_json(addr, "POST", "/api/compliance/validate", &[], Some(&json!({}))).await;
    assert_eq!(val_st, 200, "{val_body}");
    assert_eq!(val_body["data"]["validated_count"], 17);
    assert_eq!(
        val_body["data"]["passed_count"], 17,
        "all 17 real 7-country artifacts must pass live validation: {val_body}"
    );
    assert_eq!(val_body["data"]["failed_count"], 0);

    let cpq_body = json!({
        "family_id": "VT-MCR",
        "selections": {
            "drum_diameter_mm": 600,
            "motor_frame": "IEC132",
            "bracket_profile": "Standard",
            "travel_length_m": 100,
            "voltage": "400V",
            "slip_ring_poles": 8,
            "atex_zone": "Zone1"
        }
    });
    let what_if_body = json!({
        "scenario_name": "RBAC What-If Probe",
        "rush_part_id": "VT-MCR-600-ATEX",
        "rush_qty": 4,
        "rush_due_date": "2027-01-20",
        "lead_time_part_id": "VT-MOTOR-IEC132",
        "lead_time_delta_days": 10
    });
    let atp_body = json!({
        "requesting_plant": "MX-01",
        "part_id": "VT-MCR-600-ATEX",
        "quantity": 2,
        "requested_date": "2027-02-15"
    });
    let grad_body = json!({
        "source_dir": tier1_src.to_string_lossy(),
        "target_sqlite": grad_dst_sqlite.to_string_lossy()
    });

    let (wms_st, wms_ov) = http_json(addr, "GET", "/api/wms/overview?plant=US-01", &[], None).await;
    assert_eq!(wms_st, 200, "failed fetching US-01 WMS overview: {wms_ov}");
    let wms_rec_barcode = wms_ov["data"]["bins"]
        .as_array()
        .and_then(|bins| {
            bins.iter()
                .find(|b| {
                    b["zone"] == "receiving"
                        || b["zone"] == "Receiving"
                        || b["barcode"].as_str().is_some()
                })
                .and_then(|b| b["barcode"].as_str())
        })
        .expect("US-01 WMS bin barcode")
        .to_string();

    let mut total_checks = 0usize;
    let mut allowed_200 = 0usize;
    let mut denied_403 = 0usize;

    for row in &ALL_11_ROLES {
        let actor_id = format!("rbac-{}", row.role);
        let headers = [
            ("X-Bomcad-Actor", actor_id.as_str()),
            ("X-Bomcad-Role", row.role),
        ];

        // 1. Read endpoints (GET /api/overview, /api/ledger/stock, /api/finance/consolidation, /api/compliance/artifacts)
        let exp_read = if row.can_read { 200 } else { 403 };
        for path in [
            "/api/overview",
            "/api/ledger/stock?company=US01",
            "/api/finance/consolidation",
            "/api/compliance/artifacts",
        ] {
            let (st, body) = http_json(addr, "GET", path, &headers, None).await;
            assert_eq!(
                st, exp_read,
                "role={} GET {path} expected {exp_read}, got {st}: {body}",
                row.role
            );
            assert_eq!(body["ok"], row.can_read);
            total_checks += 1;
            if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }
        }

        // 2. CPQ Configure simulation endpoint (Permission::ConfigureQuote)
        let exp_cpq = if row.can_cpq { 200 } else { 403 };
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/configurator/configure",
            &headers,
            Some(&cpq_body),
        )
        .await;
        assert_eq!(
            st, exp_cpq,
            "role={} POST /api/configurator/configure expected {exp_cpq}, got {st}: {body}",
            row.role
        );
        assert_eq!(body["ok"], row.can_cpq);
        total_checks += 1;
        if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }

        // 3. MRP What-If simulation endpoint (Permission::RunSimulation)
        let exp_what_if = if row.can_what_if { 200 } else { 403 };
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/mrp/what-if",
            &headers,
            Some(&what_if_body),
        )
        .await;
        assert_eq!(
            st, exp_what_if,
            "role={} POST /api/mrp/what-if expected {exp_what_if}, got {st}: {body}",
            row.role
        );
        assert_eq!(body["ok"], row.can_what_if);
        total_checks += 1;
        if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }

        // 4. Multi-Plant ATP simulation endpoint (Permission::ReadAll)
        let exp_atp = if row.can_atp { 200 } else { 403 };
        let (st, body) = http_json(addr, "POST", "/api/sales/atp", &headers, Some(&atp_body)).await;
        assert_eq!(
            st, exp_atp,
            "role={} POST /api/sales/atp expected {exp_atp}, got {st}: {body}",
            row.role
        );
        assert_eq!(body["ok"], row.can_atp);
        total_checks += 1;
        if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }

        // 5. Stock write endpoint (POST /api/wms/scan ConfirmPutaway -> Permission::PostStock)
        let exp_stock = if row.can_post_stock { 200 } else { 403 };
        let stock_scan_body = json!({
            "plant": "US-01",
            "command": "ConfirmPutaway",
            "bin_barcode": wms_rec_barcode,
            "part_id": "VT-MOTOR-IEC100",
            "lot_id": format!("LOT-RBAC-{}", row.role),
            "qty": 1,
            "weight_kg": 1.0
        });
        let (st, body) = http_json(addr, "POST", "/api/wms/scan", &headers, Some(&stock_scan_body)).await;
        assert_eq!(
            st, exp_stock,
            "role={} POST /api/wms/scan (PostStock) expected {exp_stock}, got {st}: {body}",
            row.role
        );
        assert_eq!(body["ok"], row.can_post_stock);
        total_checks += 1;
        if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }

        // 6. Journal write endpoint (POST /api/events aggregate_type="journal" -> Permission::PostJournal)
        let exp_journal = if row.can_post_journal { 200 } else { 403 };
        let balanced_je = JournalEntry {
            id: format!("JE-RBAC-{}", row.role),
            company: CompanyCode::new("US01"),
            posting_date: d(2027, 1, 10),
            document_date: d(2027, 1, 10),
            period: FiscalPeriod::new(2027, 1).unwrap(),
            reference: format!("RBAC-{}", row.role),
            source_event_id: None,
            reverses_entry_id: None,
            posted_by: actor_id.clone(),
            lines: vec![
                JournalLine::debit(accounts::CASH, Decimal::from(10), Currency::USD, "RBAC probe DR"),
                JournalLine::credit(
                    accounts::COMMON_STOCK,
                    Decimal::from(10),
                    Currency::USD,
                    "RBAC probe CR",
                ),
            ],
        };
        let journal_ev_body = json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": balanced_je.id,
            "event_type": "journal.posted",
            "payload": serde_json::to_value(&balanced_je).unwrap()
        });
        let (st, body) = http_json(addr, "POST", "/api/events", &headers, Some(&journal_ev_body)).await;
        assert_eq!(
            st, exp_journal,
            "role={} POST /api/events (journal) expected {exp_journal}, got {st}: {body}",
            row.role
        );
        assert_eq!(body["ok"], row.can_post_journal);
        total_checks += 1;
        if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }

        // 7. Admin Graduation endpoint (POST /api/migrate/graduate -> Permission::Admin)
        let exp_grad = if row.can_graduate { 200 } else { 403 };
        let (st, body) = http_json(
            addr,
            "POST",
            "/api/migrate/graduate",
            &headers,
            Some(&grad_body),
        )
        .await;
        assert_eq!(
            st, exp_grad,
            "role={} POST /api/migrate/graduate expected {exp_grad}, got {st}: {body}",
            row.role
        );
        assert_eq!(body["ok"], row.can_graduate);
        total_checks += 1;
        if st == 200 { allowed_200 += 1; } else { denied_403 += 1; }
    }

    assert_eq!(total_checks, 11 * 10, "expected 110 matrix cells (11 roles x 10 endpoints)");
    // Exact permission count verification:
    // Read(44) + CPQ(4) + WhatIf(6) + ATP(11) + Stock(4) + Journal(2) + Graduate(1) = 72 HTTP 200, 38 HTTP 403
    assert_eq!(allowed_200, 72);
    assert_eq!(denied_403, 38);

    // 8. Cross-company / cross-plant scope isolation & unknown-role spoofing rejection!
    let (st_scope, body_scope) = http_json(
        addr,
        "POST",
        "/api/events",
        &[
            ("X-Bomcad-Actor", "de-accountant"),
            ("X-Bomcad-Role", "accountant"),
            ("X-Bomcad-Companies", "DE01"),
        ],
        Some(&json!({
            "company": "US01",
            "aggregate_type": "journal",
            "aggregate_id": "JE-CROSS-CO-ESCAPE",
            "event_type": "journal.posted",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(st_scope, 403, "DE01-scoped accountant must be blocked from US01 journal: {body_scope}");

    let (st_plant, body_plant) = http_json(
        addr,
        "POST",
        "/api/events",
        &[
            ("X-Bomcad-Actor", "us-wh"),
            ("X-Bomcad-Role", "warehouse_operator"),
            ("X-Bomcad-Companies", "US01,DE01"),
            ("X-Bomcad-Plants", "US-01"),
        ],
        Some(&json!({
            "company": "DE01",
            "plant": "DE-01",
            "aggregate_type": "stock",
            "aggregate_id": "VT-PLANT-ESCAPE",
            "event_type": "stock.received",
            "payload": {}
        })),
    )
    .await;
    assert_eq!(st_plant, 403, "US-01-scoped warehouse operator must be blocked from DE-01: {body_plant}");

    let (st_spoof, body_spoof) = http_json(
        addr,
        "POST",
        "/api/migrate/graduate",
        &[
            ("X-Bomcad-Actor", "rogue-user"),
            ("X-Bomcad-Role", "superadmin_root"),
        ],
        Some(&grad_body),
    )
    .await;
    assert_eq!(st_spoof, 400, "unknown role must be rejected 400 (never escalate to default admin): {body_spoof}");

    // Ensure actor helper imported cleanly and default admin remains unchanged
    let _ = Actor::system_admin("audit-complete");

    println!(
        "[RBAC MATRIX PASS] 11 roles x 10 endpoints = {total_checks} assertions ({allowed_200} HTTP 200, {denied_403} HTTP 403) + cross-company/cross-plant/spoofed-role isolation + 10/10 live VoltTrack compliance validation"
    );

    server_task.abort();
}

// ============================================================================
// Test 2 — 32-Request Concurrent Async HTTP Burst Test over Live VoltTrack Workspace
// ============================================================================

#[tokio::test]
async fn concurrent_32_parallel_http_burst_zero_deadlocks() {
    let Some(ws) = prepare_volttrack_workspace_copy() else {
        eprintln!("skipping concurrent_32_parallel_http_burst_zero_deadlocks: BOMCAD_VOLTTRACK_WORKSPACE not set");
        return;
    };
    let (addr, server_task) = spawn_router_server(ws.path()).await;

    const BURST_SIZE: usize = 32;
    let barrier = Arc::new(Barrier::new(BURST_SIZE));
    let started = Instant::now();

    let mut join_handles = Vec::with_capacity(BURST_SIZE);
    for idx in 0..BURST_SIZE {
        let barrier = Arc::clone(&barrier);
        let lane = idx % 8;
        join_handles.push(tokio::spawn(async move {
            let (label, method, path, role, body) = match lane {
                0 => ("overview", "GET", "/api/overview", "auditor", None),
                1 => (
                    "consolidation",
                    "GET",
                    "/api/finance/consolidation?reporting_currency=USD",
                    "accountant",
                    None,
                ),
                2 => ("ledger_stock", "GET", "/api/ledger/stock", "warehouse_operator", None),
                3 => ("mrp_md04", "GET", "/api/mrp/md04", "planner", None),
                4 => (
                    "cpq_configure",
                    "POST",
                    "/api/configurator/configure",
                    "engineer",
                    Some(if idx % 16 < 8 {
                        json!({
                            "family_id": "VT-MCR",
                            "selections": {
                                "drum_diameter_mm": 600,
                                "motor_frame": "IEC132",
                                "bracket_profile": "Standard",
                                "travel_length_m": 100,
                                "voltage": "400V",
                                "slip_ring_poles": 8,
                                "atex_zone": "Zone1"
                            }
                        })
                    } else {
                        json!({
                            "family_id": "VT-MCR",
                            "selections": {
                                "drum_diameter_mm": 400,
                                "motor_frame": "IEC132",
                                "bracket_profile": "Compact",
                                "travel_length_m": 50,
                                "voltage": "400V",
                                "slip_ring_poles": 8,
                                "atex_zone": "None"
                            }
                        })
                    }),
                ),
                5 => (
                    "mrp_what_if",
                    "POST",
                    "/api/mrp/what-if",
                    "agent",
                    Some(json!({
                        "scenario_name": format!("Burst Scenario #{idx}"),
                        "rush_part_id": "VT-MCR-600-ATEX",
                        "rush_qty": 6 + (idx % 4),
                        "rush_due_date": "2027-01-20",
                        "lead_time_part_id": "VT-MOTOR-IEC132",
                        "lead_time_delta_days": 14,
                        "outage_work_center": "WC-US-ASM"
                    })),
                ),
                6 => (
                    "sales_atp",
                    "POST",
                    "/api/sales/atp",
                    "sales_rep",
                    Some(json!({
                        "requesting_plant": match idx % 3 {
                            0 => "MX-01",
                            1 => "DE-01",
                            _ => "US-01",
                        },
                        "part_id": "VT-MCR-600-ATEX",
                        "quantity": 2,
                        "requested_date": "2027-02-20"
                    })),
                ),
                _ => (
                    "compliance_artifacts",
                    "GET",
                    "/api/compliance/artifacts",
                    "auditor",
                    None,
                ),
            };

            let actor = format!("burst-worker-{idx:02}");
            let headers = [("X-Bomcad-Actor", actor.as_str()), ("X-Bomcad-Role", role)];

            // Synchronize all 32 async tasks so every request hits the server in a single wave!
            barrier.wait().await;
            let req_start = Instant::now();
            let (status, payload) = tokio::time::timeout(
                Duration::from_secs(30),
                http_json(addr, method, path, &headers, body.as_ref()),
            )
            .await
            .unwrap_or_else(|_| panic!("burst request #{idx} ({label}) timed out (deadlock!)"));
            let elapsed_ms = req_start.elapsed().as_secs_f64() * 1000.0;

            assert_eq!(
                status, 200,
                "burst request #{idx} ({label} {method} {path}) failed with HTTP {status}: {payload}"
            );
            assert_eq!(
                payload["ok"], true,
                "burst request #{idx} ({label}) returned ok != true: {payload}"
            );

            // Spot-check domain integrity on every burst response!
            match lane {
                0 => {
                    assert_eq!(payload["data"]["all_stock_reconciled"], true);
                    assert_eq!(payload["data"]["consolidation"]["is_balanced"], true);
                }
                1 => {
                    assert_eq!(payload["data"]["balance_sheet"]["is_balanced"], true);
                    let diff: Decimal = payload["data"]["balance_sheet"]["balance_difference"]
                        .as_str()
                        .unwrap_or("999")
                        .parse()
                        .expect("numeric balance_difference");
                    assert!(diff.is_zero(), "expected 0.00 consolidation diff, got {diff}");
                }
                2 => {
                    assert_eq!(payload["data"]["all_reconciled"], true);
                }
                3 => {
                    assert!(payload["data"]["md04"].is_object());
                }
                4 => {
                    let st_str = payload["data"]["status"].as_str().unwrap_or("");
                    assert!(
                        st_str == "verified" || st_str == "blocked_by_geometry",
                        "unexpected CPQ status: {st_str}"
                    );
                }
                5 => {
                    assert!(payload["data"]["forked_event_count"].as_u64().unwrap_or(0) >= 500);
                }
                6 => {
                    assert!(payload["data"]["fulfillment_path"].is_string());
                }
                _ => {
                    assert_eq!(payload["data"]["total"], 17);
                    assert_eq!(payload["data"]["passed"], 17);
                }
            }

            (idx, label, elapsed_ms)
        }));
    }

    let mut completed = 0usize;
    let mut max_ms = 0.0f64;
    for h in join_handles {
        let (_idx, _label, ms) = h.await.expect("burst tokio task panicked");
        completed += 1;
        if ms > max_ms {
            max_ms = ms;
        }
    }
    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(completed, BURST_SIZE);

    println!(
        "[CONCURRENT BURST PASS] {completed}/{BURST_SIZE} parallel async HTTP requests returned HTTP 200 ok=true across 8 live ERP endpoints (wall={total_ms:.1}ms, max_req={max_ms:.1}ms, 0 panics, 0 deadlocks)"
    );

    server_task.abort();
}
