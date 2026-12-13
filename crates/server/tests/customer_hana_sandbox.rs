//! Permanent Customer Replay Suite #6 (Gate 6):
//! **Brenner-Kessler Industrial Systems (`BKQ` — Production SAP HANA SQL Full-Copy Sandbox)**
//!
//! End-to-end HTTP + `TenantDb` + OData v4 verification over real `v2_router(state)` proving
//! every single one of **`H6-01` through `H6-21`** across all 5 Brenner-Kessler personas:
//! - **Viktor (`H6-01..05`)**: `MANDT=100` strict isolation (zero `000`/`200` leakage), 100% table &
//!   column coverage (`0` silent drops), `ZBK_ECO_REDLINE` (`14` rows), `ZZ_*` full-text search
//!   (`2B201`, `XV-4401A`), `TCURX` JPY `×100` (`¥1,250,000`, `¥1,542,500`), `TCURR` inverted
//!   `79739384 -> 2026-06-15`, `BUT000` dual-role Customer+Vendor, ZERO raw PII anywhere in
//!   `TenantDb`, host-path confinement (`403`/`400`), fail-closed `401`, and `Role::Agent` `403` on writes.
//! - **Elena (`H6-06..09`)**: `SO 0000501422` 7-step `PRCD_ELEMENTS` (`€68,760.00`, `VPRS 30.66%`),
//!   `UKMBP_CMS_SGM` hold (`+€18,400`), `Simulate Release` sandbox delta -> `Compare vs HANA Source`
//!   (`1` delta) -> `Reset Snapshot` (`0` deltas), `SO 0000501887` 4-party `VBPA` + 6-hop `VBFA` +
//!   KMAT `CUOBJ`/`AUSP` (`ATEX_ZONE=ZONE1`, `VA00`), Return `0000600311` (`651`, `0` outbound MRP
//!   demand, `ABGRU=04` excluded, `CR 0000700109` `€3,900.00` dispute).
//! - **Kenji (`H6-10..13`)**: 5-way `MMBE` special stock (`MARD`/`MSLB O`/`MSKA E`/`MKOL K @ $0.00`/
//!   `MCHB` expired `B2025-041` excluded -> `50 EA` nettable + `QALS 01000049210`), June/July `AENR`
//!   BOM cutover (`BK-BEARING-OLD` vs `BK-BEARING-CERAMIC`), `0` phantom orders, `14 + 6 = 20`
//!   `ALPGR`, `60/40` `EQUK`/`EQUP` (`12/8`), `PO 4500088104` `EKBE` (`+10 EA / ¥125,000`), `EORD`
//!   blocked `VEND-JP-THK` -> `VEND-DE-REXROTH`, and `541`/`543` subcontract GL `1315`.
//! - **Claudia (`H6-14..17`)**: `0L` vs `2L` ledger isolation (zero double-counting), `0000113100` ->
//!   `Asset`, `FBL1N` residual `¥617,000` / `$4,000.00` + `¥10,500` realized FX loss, `MIRO 5105610402`
//!   (`SPGRP`/`SPGRM`) + `2110 WRX` aging (`€412,850.00` / `€38,200.00` 90+, `Δ = 0.00`), `0L`
//!   Consolidated BS (`RASSC` + `$11,718.00` IC profit elim, `Δ = 0.00`), Controlling P&L, Dual-Book
//!   Asset `000001000420` (`€420k` vs `€318k`), and Material Ledger `PUP €8,942.50`.
//! - **Anika (`H6-18..20`)**: `ECM 5000000412` (`3 Scrap WIP / 7 Zero-Cost Cutover / 3 Replacement
//!   Castings` + `ECM-STALE-ORDER-REV`), `DRAW`/`DRAD` (`RL` vs `IA` blocked) + `CABN`/`AUSP`
//!   metallurgy/ATEX, `POST /hana/engineering/validate-order` -> HTTP `422` citing
//!   `MARC.MMSTA = '04'` for `BK-SEAL-VITON-70` in Plant `2010` (`200` in `1010`), and
//!   `PLM-CROSS-PLANT-REVLV-DRIFT` (`2010 Rev 03` vs `1010 Rev 01`).
//! - **Gate 6 (`H6-21`)**: Live SQLite `PRAGMA table_info` audit across ALL `BKQ` tables & columns
//!   verified 100.0% represented in `/api/v2/tenants/brenner-kessler-bkq/hana/*` with ZERO silent
//!   drops, PLUS live authenticated OData v4 proof (`A_Product`, `MaterialBOM`, `A_SalesOrder`,
//!   `PurchaseOrder`)!

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use bomcad_auth::{AuthMode, CorsPolicy, TOKEN_PREFIX_AGENT};
use bomcad_sap_bridge::hana::{
    decode_sap_inverted_gdatu, find_raw_pii_leaks, write_bkq_sqlite_fixture,
};
use bomcad_server::{V2State, v2_router};
use rusqlite::Connection;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tempfile::tempdir;
use tower::ServiceExt;

const TENANT: &str = "brenner-kessler-bkq";

fn d(s: &str) -> Decimal {
    s.parse::<Decimal>()
        .unwrap_or_else(|e| panic!("invalid decimal '{s}': {e}"))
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
            Body::from(serde_json::to_vec(v).expect("serialize JSON"))
        }
        None => Body::empty(),
    };
    let req = builder.body(req_body).expect("build request");
    let resp = app.clone().oneshot(req).await.expect("oneshot router");
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body")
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

fn extract_cookie(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::SET_COOKIE)
        .expect("expected Set-Cookie")
        .to_str()
        .expect("utf-8 cookie");
    raw.split(';').next().expect("cookie pair").trim().to_string()
}

/// Boots real `v2_router(state)` in `MultiUser` mode, registers Viktor (admin), creates tenant
/// `brenner-kessler-bkq`, writes real `BKQ` HANA SQLite mirror inside tenant dir, and mints a
/// scoped `Role::Agent` bearer token.
async fn boot_bkq_harness() -> (
    tempfile::TempDir,
    Arc<V2State>,
    Router,
    String,
    String,
    std::path::PathBuf,
) {
    let tmp = tempdir().expect("tempdir");
    let state = Arc::new(
        V2State::open_with_cors(
            tmp.path(),
            Some(AuthMode::MultiUser),
            CorsPolicy::for_local_port(3480),
        )
        .expect("open V2State"),
    );
    let app = v2_router(state.clone());

    // Register Viktor & login
    let (st, _, reg) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/register",
        &[],
        Some(&json!({
            "email": "viktor@brenner-kessler.example",
            "display_name": "Viktor Hartmann",
            "password": "bkq-enterprise-password-2026"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg}");

    let (st, hdrs, login) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/login",
        &[],
        Some(&json!({
            "email": "viktor@brenner-kessler.example",
            "password": "bkq-enterprise-password-2026"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{login}");
    let cookie = extract_cookie(&hdrs);

    // Create tenant `brenner-kessler-bkq`
    let (st, _, created) = send_json(
        &app,
        Method::POST,
        "/api/v2/tenants",
        &[("Cookie", &cookie)],
        Some(&json!({
            "slug": TENANT,
            "legal_name": "Brenner-Kessler Industrial Systems GmbH",
            "company_code": "2000",
            "business_profile": "enterprise_mfg",
            "currency": "EUR"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created}");

    // Mint scoped read-only Agent token (`bca_...`)
    let (st, _, tok) = send_json(
        &app,
        Method::POST,
        "/api/v2/auth/tokens",
        &[("Cookie", &cookie)],
        Some(&json!({
            "tenant_slug": TENANT,
            "label": "bkq-hana-copilot",
            "is_agent": true,
            "roles": ["admin"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{tok}");
    let agent_raw = tok["data"]["token"].as_str().expect("agent token");
    assert!(agent_raw.starts_with(TOKEN_PREFIX_AGENT));
    let agent_auth = format!("Bearer {agent_raw}");

    // Materialize a real on-disk BKQ HANA SQLite mirror inside the tenant's confined root
    let tenant_dir = state.tenants.tenant_dir(TENANT).expect("tenant dir");
    let mirror_path = tenant_dir.join("bkq_hana_mirror.sqlite");
    write_bkq_sqlite_fixture(&mirror_path).expect("write real BKQ SQLite HANA mirror");

    (tmp, state, app, cookie, agent_auth, mirror_path)
}

#[tokio::test]
async fn customer_hana_sandbox_full_replay_h6_01_through_h6_21() {
    let (_tmp, state, app, cookie, agent_auth, mirror_path) = boot_bkq_harness().await;
    let auth_h = [("Cookie", cookie.as_str())];
    let agent_h = [("Authorization", agent_auth.as_str())];

    // Subscribe to per-tenant SSE channel to verify live write notifications!
    let mut sse_rx = state.subscribe_tenant_sse(TENANT);

    // =========================================================================
    // Security Pre-Checks: Fail-Closed 401, Path Confinement (403/400), Agent 403
    // =========================================================================

    // Anonymous & forged X-Bomcad-* rejected with 401
    let (st_anon, _, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/coverage"),
        &[("X-Bomcad-Role", "admin"), ("X-Bomcad-Actor", "spoof")],
        None,
    )
    .await;
    assert_eq!(st_anon, StatusCode::UNAUTHORIZED);

    // Role::Agent strictly rejected with 403 on POST /hana/import
    let (st_agent_imp, _, ag_imp_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/import"),
        &agent_h,
        Some(&json!({ "source_kind": "bkq_fixture", "mandt": "100", "mask_pii": true, "commit": true })),
    )
    .await;
    assert_eq!(st_agent_imp, StatusCode::FORBIDDEN, "{ag_imp_body}");

    // Host-path confinement rejects `/etc/passwd` (403) and `../escape.sqlite` (400)
    let (st_etc, _, etc_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/import"),
        &auth_h,
        Some(&json!({
            "source_kind": "sqlite",
            "source_path": "/etc/passwd",
            "mandt": "100",
            "mask_pii": true,
            "commit": true
        })),
    )
    .await;
    assert_eq!(st_etc, StatusCode::FORBIDDEN, "expected 403 for /etc/passwd: {etc_body}");

    let (st_trav, _, trav_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/import"),
        &auth_h,
        Some(&json!({
            "source_kind": "sqlite",
            "source_path": "../escape.sqlite",
            "mandt": "100",
            "mask_pii": true,
            "commit": true
        })),
    )
    .await;
    assert_eq!(
        st_trav,
        StatusCode::BAD_REQUEST,
        "expected 400 for '..' traversal: {trav_body}"
    );

    // =========================================================================
    // H6-01 .. H6-05 (Viktor): Real SQLite HANA Import, MANDT=100 Isolation,
    // 100% Coverage, ZBK_ECO_REDLINE, ZZ_* Search, TCURX/TCURR, BUT000, Zero PII
    // =========================================================================

    let (st, _, import_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/import"),
        &auth_h,
        Some(&json!({
            "source_kind": "sqlite",
            "source_path": "bkq_hana_mirror.sqlite",
            "mandt": "100",
            "mask_pii": true,
            "as_of_date": "2026-06-15",
            "commit": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "HANA SQLite import failed: {import_resp}");
    assert_eq!(import_resp["ok"], true);
    let imp = &import_resp["data"];
    assert_eq!(imp["mandt"], "100");
    assert_eq!(imp["pii_masked"], true);
    assert_eq!(imp["committed"], true);

    // Confirm SSE broadcast fired on import
    let sse_imp = sse_rx.try_recv().expect("expected SSE event on HANA import");
    assert_eq!(sse_imp["event_type"], "hana.sandbox.imported");

    // Agent token CAN read GET /hana/coverage (200)
    let (st, _, cov_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/coverage"),
        &agent_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cov_resp}");
    let cov = &cov_resp["data"];

    // H6-01: MANDT=100 strict isolation (000 and 200 excluded, decoy rows filtered)
    assert_eq!(cov["mandt"], "100");
    assert_eq!(cov["pii_masked"], true);
    assert_eq!(cov["tie_out_checks"]["mandt_isolated"], true);
    assert_eq!(cov["tie_out_checks"]["acdoca_0l_balanced"], true);
    assert_eq!(cov["tie_out_checks"]["acdoca_2l_balanced"], true);
    assert_eq!(cov["tie_out_checks"]["jpy_tcurx_verified"], true);
    let excluded = cov["tie_out_checks"]["excluded_clients"]
        .as_array()
        .expect("excluded_clients");
    let excluded_strs: BTreeSet<&str> = excluded.iter().filter_map(Value::as_str).collect();
    assert!(excluded_strs.contains("000"), "must exclude MANDT=000: {excluded:?}");
    assert!(excluded_strs.contains("200"), "must exclude MANDT=200: {excluded:?}");
    assert!(
        cov["tie_out_checks"]["decoy_rows_filtered"].as_u64().unwrap() >= 4,
        "must filter client 000/200 decoy rows: {cov}"
    );

    // H6-02: 100% table & column coverage + ZBK_ECO_REDLINE 14 rows
    let tables_discovered = cov["tables_discovered"].as_u64().unwrap();
    let tables_imported = cov["tables_imported"].as_u64().unwrap();
    assert_eq!(tables_imported, tables_discovered);
    assert_eq!(cov["columns_silently_dropped"], 0);
    assert!(
        (cov["column_coverage_pct"].as_f64().unwrap() - 100.0).abs() < 1e-6,
        "column coverage must be 100.0%: {cov}"
    );
    let custom_tables = cov["custom_tables"].as_array().expect("custom_tables");
    let zbk = custom_tables
        .iter()
        .find(|t| t["sap_table"] == "ZBK_ECO_REDLINE")
        .expect("ZBK_ECO_REDLINE must be in custom_tables");
    assert_eq!(zbk["row_count"], 14);
    assert_eq!(zbk["rows"].as_array().unwrap().len(), 14);

    // H6-02: ZZ_* search for "2B201" (MARA.ZZ_EXPORT_ECCN) and "XV-4401A" (VBAP.ZZ_TAG_NO)
    let (st, _, s_eccn) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/search-extensions?q=2B201"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{s_eccn}");
    assert!(
        s_eccn["data"]["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sap_table"] == "MARA"
                && m["matched_field"] == "ZZ_EXPORT_ECCN"
                && m["matched_value"] == "2B201"),
        "expected MARA.ZZ_EXPORT_ECCN = 2B201 match: {s_eccn}"
    );

    let (st, _, s_tag) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/search-extensions?q=XV-4401A"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{s_tag}");
    assert!(
        s_tag["data"]["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sap_table"] == "VBAP" && m["matched_field"] == "ZZ_TAG_NO"),
        "expected VBAP.ZZ_TAG_NO match: {s_tag}"
    );

    // H6-03: TCURX JPY ×100 (PO ¥1,250,000 + AP Invoice ¥1,542,500) & TCURR 79739384 -> 2026-06-15
    assert_eq!(
        d(cov["checksums"]["jpy_po_sample_total"].as_str().unwrap()),
        d("1250000")
    );
    assert_eq!(
        d(cov["checksums"]["jpy_ap_invoice_total"].as_str().unwrap()),
        d("1542500")
    );
    assert_eq!(
        decode_sap_inverted_gdatu("79739384").unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
    );

    // H6-04: BUT000 Dual-Role Customer + Vendor preserved in lineage (and masked!)
    let (st, _, bp_lin) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/lineage/business_partner/0000104200"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bp_lin}");
    assert_eq!(bp_lin["data"]["pii_masked"], true);
    assert_eq!(bp_lin["data"]["mandt"], "100");

    // Verify dual-role BP (BP-DUAL-01 / BUT100 FLCU01 + FLVN01) exists in BUT000 lineage
    let (st, _, but_tbl) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/lineage/table/BUT100"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{but_tbl}");
    let but100_recs = but_tbl["data"]["records"].as_array().unwrap();
    let mut roles_by_partner: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in but100_recs {
        let p = r["raw_columns"]["PARTNER"].as_str().unwrap_or("").to_string();
        let role = r["raw_columns"]["RLTYP"].as_str().unwrap_or("").to_string();
        roles_by_partner.entry(p).or_default().insert(role);
    }
    assert!(
        roles_by_partner
            .values()
            .any(|roles| roles.iter().any(|r| r.starts_with("FLCU"))
                && roles.iter().any(|r| r.starts_with("FLVN"))),
        "expected dual-role Customer+Vendor BP in BUT100: {roles_by_partner:?}"
    );

    // H6-05: ZERO raw PII anywhere across ALL TenantDb SQLite tables!
    {
        let db = state.open_tenant(TENANT).expect("open tenant db");
        let full_text: String = db
            .with_reader(|conn| {
                let mut tables_stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                )?;
                let table_names: Vec<String> = tables_stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                let mut buf = String::new();
                for tbl in table_names {
                    let mut st = conn.prepare(&format!("SELECT * FROM \"{tbl}\""))?;
                    let col_count = st.column_count();
                    let mut rows = st.query([])?;
                    while let Some(row) = rows.next()? {
                        for idx in 0..col_count {
                            if let Ok(s) = row.get::<_, String>(idx) {
                                buf.push_str(&s);
                                buf.push(' ');
                            }
                        }
                    }
                }
                Ok(buf)
            })
            .expect("scan all TenantDb tables");
        const RAW_BKQ_PII: &[&str] = &[
            "NO9386011117947",
            "NO987654321MVA",
            "ap@nordicmarine.no",
            "orders@chevrongulf.example.com",
            "+47-55-550100",
            "+1-713-555-0100",
            "Strandgaten 18",
            "1400 Smith St",
            "DE811115368",
            "US160757636",
        ];
        let leaks = find_raw_pii_leaks(&full_text, RAW_BKQ_PII);
        assert!(
            leaks.is_empty(),
            "H6-05 FAILURE: raw PII leaked into TenantDb SQLite: {leaks:?}"
        );
        // Also assert zero client 200/000 decoy IDs leaked into live projections or masters!
        assert!(!full_text.contains("0000999001"), "decoy client 200 SO leaked");
        assert!(!full_text.contains("4500999999"), "decoy client 200 PO leaked");
        assert!(!full_text.contains("Training Decoy Company"), "decoy client 200 T001 leaked");
    }

    // =========================================================================
    // H6-06 .. H6-09 (Elena): SD Pricing Waterfall, UKM Hold + Simulate Release
    // + Compare + Reset, 4-Party VBPA + 6-Hop VBFA + KMAT, Return 651/ABGRU/CR
    // =========================================================================

    let (st, _, sd_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/sales/orders"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sd_resp}");
    let sd_orders = sd_resp["data"]["orders"].as_array().unwrap();

    // H6-06 & H6-07: SO 0000501422 7-step PRCD_ELEMENTS (€68,760.00, VPRS 30.66%) + UKM Hold
    let so1422 = sd_orders
        .iter()
        .find(|o| o["vbeln"] == "0000501422")
        .expect("SO 0000501422");
    assert_eq!(so1422["credit_blocked"], true);
    assert_eq!(so1422["cmgst"], "B");
    assert_eq!(so1422["billing_block_faksk"], "02");
    assert_eq!(d(so1422["credit_over_limit"].as_str().unwrap()), d("18400"));

    let l10 = so1422["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["posnr"] == "000010")
        .expect("line 000010");
    assert_eq!(
        d(l10["pricing_waterfall"]["customer_net_value"].as_str().unwrap()),
        d("68760.00")
    );
    assert_eq!(
        d(l10["pricing_waterfall"]["statistical_cost_vprs"].as_str().unwrap()),
        d("47680.00")
    );
    assert_eq!(
        d(l10["pricing_waterfall"]["contribution_margin_pct"].as_str().unwrap()),
        d("30.66")
    );
    assert_eq!(d(l10["shipped_qty"].as_str().unwrap()), d("2"));
    assert_eq!(d(l10["open_qty"].as_str().unwrap()), d("2"));

    let l20 = so1422["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["posnr"] == "000020")
        .expect("line 000020");
    assert_eq!(l20["delivery_block_lifsk"], "Z2");

    // Agent token blocked (403) on simulate-release and reset-snapshot!
    let (st_ag_rel, _, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/sales/orders/0000501422/simulate-release"),
        &agent_h,
        Some(&json!({ "release": true })),
    )
    .await;
    assert_eq!(st_ag_rel, StatusCode::FORBIDDEN);
    let (st_ag_rst, _, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/reset-snapshot"),
        &agent_h,
        None,
    )
    .await;
    assert_eq!(st_ag_rst, StatusCode::FORBIDDEN);

    // Human Simulate Release -> 1 sandbox delta -> Compare vs Source -> Reset Snapshot -> 0 deltas!
    let (st, _, sim_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/sales/orders/0000501422/simulate-release"),
        &auth_h,
        Some(&json!({ "release": true, "note": "Elena sandbox what-if credit release" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sim_resp}");
    assert_eq!(sim_resp["data"]["sandbox_only"], true);
    assert_eq!(sim_resp["data"]["credit_blocked"], false);
    assert_eq!(sim_resp["data"]["cmgst"], "D");
    let sse_sim = sse_rx.try_recv().expect("SSE event on simulate-release");
    assert_eq!(sse_sim["event_type"], "hana.sandbox.credit_release_simulated");

    let (st, _, cmp1) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/compare-source"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cmp1}");
    assert_eq!(cmp1["data"]["ingestion_variance_zero"], true);
    assert_eq!(cmp1["data"]["local_delta_count"], 1);
    assert_eq!(cmp1["data"]["local_deltas"].as_array().unwrap().len(), 1);

    // Reset Snapshot restores 0 deltas AND reverts SO 0000501422 back to CMGST='B'!
    let (st, _, rst_resp) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/reset-snapshot"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rst_resp}");
    assert_eq!(rst_resp["data"]["reverted_delta_count"], 1);
    assert_eq!(rst_resp["data"]["local_delta_count"], 0);
    let sse_rst = sse_rx.try_recv().expect("SSE event on reset-snapshot");
    assert_eq!(sse_rst["event_type"], "hana.sandbox.snapshot_reset");

    let (st, _, cmp0) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/compare-source"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cmp0}");
    assert_eq!(cmp0["data"]["local_delta_count"], 0);

    // H6-08: SO 0000501887 4-Party VBPA + 6-Hop VBFA + KMAT CUOBJ/AUSP (ATEX_ZONE=ZONE1, VA00)
    let so1887 = sd_orders
        .iter()
        .find(|o| o["vbeln"] == "0000501887")
        .expect("SO 0000501887");
    assert_eq!(so1887["partner_provenance"]["distinct_party_count"], 4);
    assert_eq!(so1887["partner_split"]["sold_to"]["partner_id"], "0000108100");
    assert_eq!(so1887["partner_split"]["ship_to"]["partner_id"], "0000108104");
    assert_eq!(so1887["partner_split"]["bill_to"]["partner_id"], "0000108109");
    assert_eq!(so1887["partner_split"]["payer"]["partner_id"], "0000108112");
    assert_eq!(
        so1887["document_flow_graph"]["nodes"]
            .as_array()
            .unwrap()
            .len(),
        6,
        "SO 0000501887 must have 6-hop VBFA chain: {}",
        so1887["document_flow_graph"]
    );
    let kmat_line = &so1887["lines"][0];
    assert_eq!(kmat_line["zz_tag_no"], "XV-4401A/B");
    assert_eq!(kmat_line["variant_characteristics"]["ATEX_ZONE"], "ZONE1");
    assert_eq!(
        d(kmat_line["variant_config"]["total_extended_surcharge"]["amount"]
            .as_str()
            .unwrap()),
        d("11700.00")
    );

    // H6-09: Return Order 0000600311 (651, 0 outbound MRP demand, ABGRU=04 excluded, CR 0000700109 €3,900 dispute)
    let ret311 = sd_orders
        .iter()
        .find(|o| o["vbeln"] == "0000600311")
        .expect("Return 0000600311");
    assert_eq!(ret311["is_return"], true);
    assert_eq!(d(ret311["outbound_mrp_demand_qty"].as_str().unwrap()), d("0"));
    let disp = &ret311["return_disposition"];
    assert_eq!(disp["is_return_order"], true);
    assert_eq!(d(disp["outbound_mrp_demand_qty"].as_str().unwrap()), d("0"));
    assert_eq!(disp["is_atp_available"], false);
    assert_eq!(disp["rejected_lines"].as_array().unwrap().len(), 1);
    assert_eq!(disp["rejected_lines"][0]["rejection_reason"], "04");
    assert_eq!(
        disp["credit_memo_dispute"]["credit_memo_request_id"],
        "0000700109"
    );
    assert_eq!(
        d(disp["credit_memo_dispute"]["disputed_delta"]["amount"]
            .as_str()
            .unwrap()),
        d("3900.00")
    );

    // =========================================================================
    // H6-10 .. H6-13 (Kenji): 5-Way MMBE Special Stock, Expired Batch,
    // June/July BOM Cutover, 0 Phantoms, ALPGR 14+6=20, Quota 12/8, EKBE, EORD, 541/543
    // =========================================================================

    // H6-10 & H6-11: 5-Way MMBE Special Stock Matrix + Expired Batch Exclusion
    let (st, _, stock_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/mrp/special-stock?as_of=2026-06-15"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{stock_resp}");
    let buckets = stock_resp["data"]["buckets"].as_array().unwrap();
    // MARD 40/12/6 on BK-VALVE-BODY-316 @ 1010
    assert!(buckets.iter().any(|b| b["sap_table"] == "MARD"
        && b["matnr"] == "BK-VALVE-BODY-316"
        && b["bucket_kind"] == "unrestricted"
        && d(b["qty"].as_str().unwrap()) == d("40")));
    assert!(buckets.iter().any(|b| b["sap_table"] == "MARD"
        && b["matnr"] == "BK-VALVE-BODY-316"
        && (b["bucket_kind"] == "quarantine" || b["bucket_kind"] == "quality_inspection")
        && d(b["qty"].as_str().unwrap()) == d("12")
        && b["qals_lot"] == "01000049210"));
    assert!(buckets.iter().any(|b| b["sap_table"] == "MARD"
        && b["matnr"] == "BK-VALVE-BODY-316"
        && b["bucket_kind"] == "blocked"
        && d(b["qty"].as_str().unwrap()) == d("6")));
    // MSLB O (25 EA), MSKA E (18 EA), MKOL K (100 EA @ $0.00 GL)
    assert!(buckets.iter().any(|b| b["special_stock_indicator"] == "O"
        && d(b["qty"].as_str().unwrap()) == d("25")));
    assert!(buckets.iter().any(|b| b["special_stock_indicator"] == "E"
        && d(b["qty"].as_str().unwrap()) == d("18")));
    assert!(buckets.iter().any(|b| b["special_stock_indicator"] == "K"
        && d(b["qty"].as_str().unwrap()) == d("100")
        && d(b["gl_value"].as_str().unwrap()) == d("0")));
    // MCHB/MCHA.VFDAT batch filter: B2025-041 (30 EA) EXPIRED, B2026-099 (50 EA) nettable!
    let bf = &stock_resp["data"]["batch_filter"];
    assert_eq!(d(bf["nettable_unrestricted_qty"].as_str().unwrap()), d("50"));
    assert_eq!(d(bf["excluded_expired_qty"].as_str().unwrap()), d("30"));
    assert_eq!(bf["expired_batches"][0]["batch"]["batch_id"], "B2025-041");
    assert_eq!(bf["valid_batches"][0]["batch"]["batch_id"], "B2026-099");

    // H6-12: Live MRP Plan — June/July Bearing Cutover, 0 Phantoms, ALPGR 14+6=20, Quota 12/8
    let (st, _, mrp_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/mrp/plan?as_of=2026-06-15"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mrp_resp}");
    let mrp = &mrp_resp["data"];
    let expls = mrp["date_effective_explosions"].as_array().unwrap();
    let jun = expls
        .iter()
        .find(|e| e["order_id"] == "0000501901")
        .expect("June BK-ACT-4000 explosion");
    let jul = expls
        .iter()
        .find(|e| e["order_id"] == "0000501902")
        .expect("July BK-ACT-4000 explosion");
    assert!(
        jun["explosion"]["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["child"] == "BK-BEARING-OLD" && d(r["required_qty"].as_str().unwrap()) == d("10")),
        "June demand must explode BK-BEARING-OLD: {jun}"
    );
    assert!(
        !jun["explosion"]["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["child"] == "BK-BEARING-CERAMIC"),
        "June demand must NOT explode BK-BEARING-CERAMIC"
    );
    assert!(
        jul["explosion"]["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["child"] == "BK-BEARING-CERAMIC" && d(r["required_qty"].as_str().unwrap()) == d("10")),
        "July demand must explode BK-BEARING-CERAMIC: {jul}"
    );
    assert!(
        !jul["explosion"]["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["child"] == "BK-BEARING-OLD"),
        "July demand must NOT explode BK-BEARING-OLD"
    );
    // 0 Phantom planned orders + BK-PHANTOM-HARNESS blown through!
    assert_eq!(mrp["phantom_planned_order_count"], 0);
    assert!(
        mrp["blown_through_phantoms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "BK-PHANTOM-HARNESS")
    );
    // ALPGR G1 combined 14 + 6 = 20 (NEVER 40!)
    assert_eq!(
        d(mrp["combined_gross_requirements"]["BK-ENC-HEIDEN"].as_str().unwrap()),
        d("14")
    );
    assert_eq!(
        d(mrp["combined_gross_requirements"]["BK-ENC-RENISHAW"].as_str().unwrap()),
        d("6")
    );
    // EQUK/EQUP 60/40 quota split on 20 EA BK-CASTING-400 -> 12 VEND-DE-FOUNDRY + 8 VEND-CZ-CAST!
    let cast_quota = mrp["quota_allocations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["part_id"] == "BK-CASTING-400")
        .expect("BK-CASTING-400 quota");
    let q_allocs = cast_quota["allocation"]["allocations"].as_array().unwrap();
    assert!(q_allocs.iter().any(|a| a["vendor_id"] == "VEND-DE-FOUNDRY"
        && d(a["allocated_qty"].as_str().unwrap()) == d("12")));
    assert!(q_allocs.iter().any(|a| a["vendor_id"] == "VEND-CZ-CAST"
        && d(a["allocated_qty"].as_str().unwrap()) == d("8")));

    // H6-13: Procurement EKBE (+10 EA / ¥125,000), EORD BLOCKED, 541/543 Subcon GL 1315
    let (st, _, proc_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/procure/orders"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{proc_resp}");
    let pos = proc_resp["data"]["orders"].as_array().unwrap();
    let po8104 = pos
        .iter()
        .find(|p| p["ebeln"] == "4500088104")
        .expect("PO 4500088104");
    assert_eq!(d(po8104["po_total"].as_str().unwrap()), d("1250000"));
    assert_eq!(d(po8104["net_received_qty"].as_str().unwrap()), d("50"));
    assert_eq!(d(po8104["open_gr_qty"].as_str().unwrap()), d("50"));
    assert_eq!(d(po8104["invoiced_qty"].as_str().unwrap()), d("60"));
    assert_eq!(d(po8104["gr_ir_imbalance_qty"].as_str().unwrap()), d("10"));
    assert_eq!(d(po8104["gr_ir_imbalance_value"].as_str().unwrap()), d("125000"));
    assert_eq!(po8104["eord_blocked"], true);
    assert_eq!(po8104["fixed_alternative_vendor"], "VEND-DE-REXROTH");

    let subcons = proc_resp["data"]["subcontract_reconciliations"]
        .as_array()
        .unwrap();
    let sc299 = subcons
        .iter()
        .find(|s| s["po_number"] == "4500088299")
        .expect("subcon PO 4500088299");
    assert_eq!(d(sc299["issued_541_qty"].as_str().unwrap()), d("22"));
    assert_eq!(d(sc299["consumed_543_qty"].as_str().unwrap()), d("21"));
    assert_eq!(d(sc299["finished_101_qty"].as_str().unwrap()), d("20"));
    assert_eq!(d(sc299["scrap_variance_qty"].as_str().unwrap()), d("1"));
    assert_eq!(d(sc299["remaining_po_mslb_qty"].as_str().unwrap()), d("1"));
    assert_eq!(d(sc299["gl_1315_delta"].as_str().unwrap()), d("0"));
    assert_eq!(sc299["is_reconciled"], true);

    // =========================================================================
    // H6-14 .. H6-17 (Claudia): 0L vs 2L Ledger Isolation, 0000113100 Asset,
    // FBL1N Residual + Realized FX, MIRO/WRX 2110 Aging, 0L Consolidated BS
    // ($11,718 IC profit elim), Controlling P&L, Dual-Book Assets, ML PUP €8,942.50
    // =========================================================================

    // H6-14 & H6-17: Company 2000 0L vs 2L + Consolidated 0L BS
    let (st, _, fi_de_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/finance/ledgers?company=2000&ledger=compare&as_of=2026-06-15"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fi_de_resp}");
    let fi_de = &fi_de_resp["data"];
    assert_eq!(fi_de["coa_classifications"]["0000113100"]["account_type"], "asset");

    let cmp_fi = &fi_de["ledger_comparison"];
    assert_eq!(cmp_fi["leading_trial_balance"]["is_balanced"], true);
    assert_eq!(cmp_fi["parallel_trial_balance"]["is_balanced"], true);
    assert_eq!(cmp_fi["leading_ksl_balanced"], true);
    assert_eq!(cmp_fi["parallel_ksl_balanced"], true);
    let accts = cmp_fi["accounts"].as_array().unwrap();
    let row_1550 = accts.iter().find(|a| a["account_display"] == "1550").expect("1550");
    let row_6450 = accts.iter().find(|a| a["account_display"] == "6450").expect("6450");
    let row_2100 = accts.iter().find(|a| a["account_display"] == "2100").expect("2100");
    assert_eq!(d(row_1550["leading_hsl"].as_str().unwrap()), d("48000.00"));
    assert_eq!(d(row_1550["parallel_hsl"].as_str().unwrap()), d("0.00"));
    assert_eq!(d(row_6450["leading_hsl"].as_str().unwrap()), d("0.00"));
    assert_eq!(d(row_6450["parallel_hsl"].as_str().unwrap()), d("48000.00"));
    // Zero double-counting on 2100 AP!
    assert_eq!(d(row_2100["leading_hsl"].as_str().unwrap()), d("-48000.00"));
    assert_eq!(d(row_2100["parallel_hsl"].as_str().unwrap()), d("-48000.00"));

    // H6-17: 0L Consolidated BS with RASSC AR/AP elim + $11,718.00 IC profit elim (Δ = 0.00)
    let cons = &fi_de["consolidation"];
    assert_eq!(cons["balance_sheet"]["is_balanced"], true);
    assert_eq!(
        d(cons["balance_sheet"]["balance_difference"].as_str().unwrap()),
        d("0.00")
    );
    assert!(
        cons["eliminations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["category"] == "ar_ap"
                && d(e["eliminated_amount"].as_str().unwrap()) == d("104160.00")),
        "expected $104,160 RASSC AR/AP elimination: {}",
        cons["eliminations"]
    );
    assert!(
        cons["unrealized_ic_profit_eliminations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["part_id"] == "BK-GEAR-400"
                && d(e["eliminated_amount"].as_str().unwrap()) == d("11718.00")),
        "expected $11,718.00 BK-GEAR-400 IC profit elimination: {}",
        cons["unrealized_ic_profit_eliminations"]
    );

    // H6-15: Company 3000 (BK-JP) FBL1N Open Items — ¥617,000 / $4,000.00 residual + ¥10,500 FX loss
    let (st, _, fi_jp_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/finance/ledgers?company=3000&ledger=0L&as_of=2026-06-15"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fi_jp_resp}");
    let fbl1n = &fi_jp_resp["data"]["open_items_fbl1n"];
    assert_eq!(fbl1n["reconciles_to_gl"], true);
    assert_eq!(fbl1n["residual_count"], 1);
    assert_eq!(d(fbl1n["total_residual_functional"].as_str().unwrap()), d("617000"));
    assert_eq!(d(fbl1n["total_open_functional"].as_str().unwrap()), d("617000"));
    assert_eq!(d(fbl1n["total_open_by_tx_currency"]["USD"].as_str().unwrap()), d("4000.00"));
    assert_eq!(
        d(fbl1n["total_realized_fx_loss_functional"].as_str().unwrap()),
        d("10500")
    );

    // H6-16: MIRO 5105610402 (SPGRP/SPGRM) + 2110 WRX Aging (€412,850.00 / €38,200.00 90+)
    let (st, _, grir_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/finance/gr-ir?company=2000&as_of=2026-06-15"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{grir_resp}");
    let miro_list = grir_resp["data"]["miro_blocked_invoices"].as_array().unwrap();
    let miro402 = miro_list
        .iter()
        .find(|m| m["belnr"] == "5105610402")
        .expect("MIRO 5105610402");
    assert_eq!(miro402["has_price_block"], true);
    assert_eq!(miro402["has_qty_block"], true);
    assert_eq!(d(miro402["total_price_variance"].as_str().unwrap()), d("1450.00"));
    assert_eq!(d(miro402["total_qty_variance"].as_str().unwrap()), d("10"));

    let aging = &grir_resp["data"]["gr_ir_aging"];
    assert_eq!(aging["reconciles_to_gl"], true);
    assert_eq!(d(aging["reconciliation_delta"].as_str().unwrap()), d("0.00"));
    assert_eq!(d(aging["total_net_balance"].as_str().unwrap()), d("412850.00"));
    assert_eq!(d(aging["bucket_90_plus"].as_str().unwrap()), d("38200.00"));
    assert_eq!(aging["stale_90_plus_count"], 4);
    assert_eq!(aging["open_po_lines"].as_array().unwrap().len(), 19);

    // H6-17: Controlling P&L, Dual-Book Fixed Assets (€420k vs €318k), Material Ledger PUP €8,942.50
    let (st, _, co_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/finance/controlling?company=2000&ledger=0L&from=2026-01-01&to=2026-06-15"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{co_resp}");
    let co_rep = &co_resp["data"]["controlling_report"];
    assert!(
        co_rep["by_cost_center"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["dimension_key"] == "CC-2010-ASM"),
        "expected CC-2010-ASM slice: {co_rep}"
    );
    assert!(
        co_rep["by_profit_center"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["dimension_key"] == "PC-DRIVES")
    );
    assert!(
        co_rep["by_wbs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["dimension_key"] == "P-2026-CHEV-01")
    );
    assert!(
        co_rep["by_product_line"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["dimension_key"] == "ACTUATORS")
    );

    let asset420 = co_resp["data"]["dual_book_assets"]["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["anln1"] == "000001000420")
        .expect("Asset 000001000420");
    assert_eq!(d(asset420["book_nbv"].as_str().unwrap()), d("420000.00"));
    assert_eq!(d(asset420["tax_nbv"].as_str().unwrap()), d("318000.00"));
    assert_eq!(d(asset420["nbv_basis_delta"].as_str().unwrap()), d("102000.00"));

    let ml_gear = co_resp["data"]["material_ledger"]["materials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["matnr"] == "BK-GEAR-400")
        .expect("ML BK-GEAR-400");
    assert_eq!(d(ml_gear["standard_unit_price"].as_str().unwrap()), d("8400.00"));
    assert_eq!(d(ml_gear["periodic_unit_price"].as_str().unwrap()), d("8942.50"));
    assert_eq!(d(ml_gear["total_variance_per_unit"].as_str().unwrap()), d("542.50"));
    assert_eq!(d(ml_gear["pup_tie_out_delta"].as_str().unwrap()), d("0.00"));

    // =========================================================================
    // H6-18 .. H6-20 (Anika): ECM 5000000412 Blast Radius (3 Scrap / 7 Cutover
    // + ECM-STALE-ORDER-REV), DMS RL vs IA, AUSP, MMSTA=04 HTTP 422, REVLV Drift
    // =========================================================================

    let (st, _, plm_resp) = send_json(
        &app,
        Method::GET,
        &format!("/api/v2/tenants/{TENANT}/hana/engineering/plm"),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plm_resp}");
    let plm = &plm_resp["data"];

    // H6-18: ECM 5000000412 blast radius
    let br = &plm["primary_blast_radius"];
    assert_eq!(br["aennr"], "5000000412");
    assert_eq!(br["is_additive_geometry"], true);
    assert_eq!(br["rework_physically_impossible"], true);
    let wos = br["work_order_impacts"].as_array().unwrap();
    let wo4421 = wos.iter().find(|w| w["aufnr"] == "0001004421").expect("AFKO 0001004421");
    assert_eq!(d(wo4421["scrap_wip_qty"].as_str().unwrap()), d("3"));
    assert_eq!(d(wo4421["zero_cost_cutover_qty"].as_str().unwrap()), d("7"));
    assert_eq!(d(wo4421["replacement_casting_qty"].as_str().unwrap()), d("3"));
    assert_eq!(d(wo4421["scrap_wip_cost"]["amount"].as_str().unwrap()), d("2850.00"));

    let wo4498 = wos.iter().find(|w| w["aufnr"] == "0001004498").expect("AFKO 0001004498");
    assert_eq!(wo4498["stale_order_rev_flag"], true);
    assert!(
        wo4498["error_codes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "ECM-STALE-ORDER-REV"),
        "expected ECM-STALE-ORDER-REV on AFKO 0001004498: {wo4498}"
    );

    // H6-19: DMS RL released vs IA draft blocked + CABN/AUSP metallurgy/ATEX + ZZ_EXPORT_ECCN
    let pkt = plm["supplier_packets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["object_key"] == "BK-HSG-400")
        .expect("BK-HSG-400 supplier packet");
    assert!(
        pkt["included_released"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["dokst"] == "RL")
    );
    assert!(
        pkt["excluded_unreleased"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["document"]["doknr"] == "DRW-BK-HSG-400"
                && e["document"]["dokvr"] == "04"
                && e["document"]["dokst"] == "IA"),
        "IA draft v04 must be excluded from supplier packet: {pkt}"
    );
    let cls = plm["classifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["object_key"] == "BK-HSG-400")
        .expect("BK-HSG-400 classification");
    assert_eq!(cls["class_name"], "Z_HYD_METALLURGY");
    assert_eq!(cls["zz_extensions"]["ZZ_EXPORT_ECCN"], "2B201");

    // H6-20: Cross-Plant REVLV Drift (2010 Rev 03 MMSTA=04 vs 1010 Rev 01 unblocked)
    let drifts = plm["revlv_drift_findings"].as_array().unwrap();
    assert!(
        drifts.iter().any(|f| f["code"] == "PLM-CROSS-PLANT-REVLV-DRIFT"
            && f["part_id"] == "BK-SEAL-VITON-70"
            && f["highest_plant"] == "2010"
            && f["highest_revlv"] == "03"
            && f["lagging_plant"] == "1010"
            && f["lagging_revlv"] == "01"
            && f["is_unblocked_lagging_on_blocked_latest"] == true),
        "expected PLM-CROSS-PLANT-REVLV-DRIFT finding: {drifts:?}"
    );

    // H6-20: POST /hana/engineering/validate-order -> HTTP 422 citing MARC.MMSTA = '04' in Plant 2010,
    //        HTTP 200 OK in Plant 1010, and Role::Agent -> HTTP 403!
    let (st_ag_val, _, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/engineering/validate-order"),
        &agent_h,
        Some(&json!({ "material": "BK-SEAL-VITON-70", "plant": "2010", "order_type": "PO" })),
    )
    .await;
    assert_eq!(st_ag_val, StatusCode::FORBIDDEN);

    let (st_422, _, body_422) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/engineering/validate-order"),
        &auth_h,
        Some(&json!({ "material": "BK-SEAL-VITON-70", "plant": "2010", "order_type": "PO" })),
    )
    .await;
    assert_eq!(st_422, StatusCode::UNPROCESSABLE_ENTITY, "{body_422}");
    let msg_422 = body_422["error"]["message"].as_str().unwrap_or("");
    assert!(
        msg_422.contains("MARC.MMSTA = '04'"),
        "422 message must cite MARC.MMSTA = '04', got: {body_422}"
    );

    let (st_200, _, body_200) = send_json(
        &app,
        Method::POST,
        &format!("/api/v2/tenants/{TENANT}/hana/engineering/validate-order"),
        &auth_h,
        Some(&json!({ "material": "BK-SEAL-VITON-70", "plant": "1010", "order_type": "PO" })),
    )
    .await;
    assert_eq!(st_200, StatusCode::OK, "{body_200}");
    assert_eq!(body_200["data"]["allowed"], true);

    // =========================================================================
    // H6-21: Automated 100% Column-Representation Gate + Live OData v4 Proof!
    // =========================================================================

    // 1. Inspect raw BKQ SQLite HANA DB schema directly via sqlite_master + PRAGMA table_info
    let raw_conn = Connection::open(&mirror_path).expect("open raw BKQ sqlite");
    let raw_tables: Vec<String> = {
        let mut st = raw_conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY upper(name)",
            )
            .expect("list raw tables");
        st.query_map([], |r| r.get::<_, String>(0))
            .expect("query raw tables")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect raw tables")
    };
    let mut raw_schema: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut raw_total_columns = 0usize;
    for tbl in &raw_tables {
        let mut st = raw_conn
            .prepare(&format!("PRAGMA table_info(\"{tbl}\")"))
            .expect("pragma table_info");
        let cols: Vec<String> = st
            .query_map([], |r| r.get::<_, String>(1))
            .expect("query cols")
            .map(|c| c.expect("col name").to_ascii_uppercase())
            .collect();
        raw_total_columns += cols.len();
        raw_schema.insert(tbl.to_ascii_uppercase(), cols);
    }

    assert_eq!(
        tables_discovered as usize,
        raw_tables.len(),
        "coverage.tables_discovered must match exact raw SQLite table count"
    );
    assert_eq!(
        tables_imported as usize,
        raw_tables.len(),
        "coverage.tables_imported must equal 100% of raw SQLite tables"
    );
    assert_eq!(
        cov["columns_discovered"].as_u64().unwrap() as usize,
        raw_total_columns,
        "coverage.columns_discovered must match exact PRAGMA table_info column total"
    );

    // 2. Assert EVERY SINGLE discovered table and non-empty column is represented in /api/v2!
    let entry_map: BTreeMap<String, &Value> = cov["table_entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["sap_table"].as_str().unwrap().to_ascii_uppercase(), e))
        .collect();
    let custom_table_map: BTreeMap<String, &Value> = custom_tables
        .iter()
        .map(|t| (t["sap_table"].as_str().unwrap().to_ascii_uppercase(), t))
        .collect();

    for (tbl_upper, raw_cols) in &raw_schema {
        let entry = entry_map
            .get(tbl_upper)
            .unwrap_or_else(|| panic!("H6-21: raw table '{tbl_upper}' missing from /hana/coverage"));
        let reported_cols: BTreeSet<String> = entry["column_names"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.to_ascii_uppercase())
            .collect();
        for col in raw_cols {
            assert!(
                reported_cols.contains(col),
                "H6-21: column '{tbl_upper}.{col}' dropped from /hana/coverage!"
            );
        }

        // For every table with imported rows, verify non-empty raw columns are live-queryable via
        // `/hana/lineage/table/{TABLE}` OR `/hana/coverage.custom_tables`!
        let rows_imported = entry["rows_imported"].as_u64().unwrap_or(0);
        if rows_imported == 0 {
            continue;
        }
        let mut api_represented_cols: BTreeSet<String> = BTreeSet::new();
        if let Some(ct) = custom_table_map.get(tbl_upper) {
            for r in ct["rows"].as_array().unwrap() {
                if let Some(obj) = r["columns"].as_object() {
                    for (k, v) in obj {
                        if v.as_str().is_some_and(|s| !s.trim().is_empty()) {
                            api_represented_cols.insert(k.to_ascii_uppercase());
                        }
                    }
                }
            }
        } else {
            let (st_t, _, tbl_lin) = send_json(
                &app,
                Method::GET,
                &format!("/api/v2/tenants/{TENANT}/hana/lineage/table/{tbl_upper}"),
                &auth_h,
                None,
            )
            .await;
            assert_eq!(
                st_t,
                StatusCode::OK,
                "H6-21: lineage endpoint missing table '{tbl_upper}': {tbl_lin}"
            );
            for r in tbl_lin["data"]["records"].as_array().unwrap() {
                if let Some(obj) = r["raw_columns"].as_object() {
                    for (k, v) in obj {
                        if v.as_str().is_some_and(|s| !s.trim().is_empty()) {
                            api_represented_cols.insert(k.to_ascii_uppercase());
                        }
                    }
                }
                if let Some(obj) = r["zz_extensions"].as_object() {
                    for k in obj.keys() {
                        api_represented_cols.insert(k.to_ascii_uppercase());
                    }
                }
            }
        }

        // Check every column that has at least one non-empty MANDT=100 value in raw SQLite!
        let client_col = if raw_cols.iter().any(|c| c == "MANDT") {
            Some("MANDT")
        } else if raw_cols.iter().any(|c| c == "RCLNT") {
            Some("RCLNT")
        } else {
            None
        };
        let query_sql = match client_col {
            Some(cc) => format!("SELECT * FROM \"{tbl_upper}\" WHERE \"{cc}\" = '100'"),
            None => format!("SELECT * FROM \"{tbl_upper}\""),
        };
        let mut qstmt = raw_conn.prepare(&query_sql).expect("query raw rows");
        let col_count = qstmt.column_count();
        let mut non_empty_raw_cols: BTreeSet<String> = BTreeSet::new();
        let mut r_iter = qstmt.query([]).expect("exec raw rows");
        while let Some(row) = r_iter.next().expect("next raw row") {
            for idx in 0..col_count {
                if let Ok(s) = row.get::<_, String>(idx)
                    && !s.trim().is_empty()
                {
                    non_empty_raw_cols.insert(raw_cols[idx].clone());
                }
            }
        }
        for col in &non_empty_raw_cols {
            assert!(
                api_represented_cols.contains(col),
                "H6-21 SILENT COLUMN DROP: '{tbl_upper}.{col}' had non-empty MANDT=100 data in HANA SQLite but was NOT represented in /api/v2! represented={api_represented_cols:?}"
            );
        }
    }

    // 3. Live Authenticated OData v4 Proof over Dual-Written BKQ TenantDb!
    let (st_prod, _, odata_products) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v2/tenants/{TENANT}/odata/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product"
        ),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st_prod, StatusCode::OK, "OData A_Product failed: {odata_products}");
    let prod_vals = odata_products["value"].as_array().expect("OData value array");
    assert!(
        prod_vals.iter().any(|p| p["Product"] == "BK-HSG-400"),
        "expected BK-HSG-400 in live OData A_Product: {odata_products}"
    );
    assert!(
        prod_vals.iter().any(|p| p["Product"] == "BK-ACT-4000"),
        "expected BK-ACT-4000 in live OData A_Product"
    );

    let (st_bom, _, odata_boms) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v2/tenants/{TENANT}/odata/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM"
        ),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st_bom, StatusCode::OK, "OData MaterialBOM failed: {odata_boms}");
    assert!(
        !odata_boms["value"].as_array().unwrap().is_empty(),
        "expected imported BKQ BOMs in live OData MaterialBOM"
    );

    let (st_so, _, odata_so) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v2/tenants/{TENANT}/odata/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder"
        ),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st_so, StatusCode::OK, "OData A_SalesOrder failed: {odata_so}");
    assert!(
        !odata_so["value"].as_array().unwrap().is_empty(),
        "expected imported BKQ Sales Orders in live OData A_SalesOrder"
    );

    let (st_po, _, odata_po) = send_json(
        &app,
        Method::GET,
        &format!(
            "/api/v2/tenants/{TENANT}/odata/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder"
        ),
        &auth_h,
        None,
    )
    .await;
    assert_eq!(st_po, StatusCode::OK, "OData PurchaseOrder failed: {odata_po}");
    assert!(
        !odata_po["value"].as_array().unwrap().is_empty(),
        "expected imported BKQ Purchase Orders in live OData PurchaseOrder"
    );
}
