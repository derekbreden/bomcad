use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use bomcad_erp_core::{CompanyCode, CompanyProfile, Currency, ErpOrigin};
use bomcad_server::revisions::{
    CostEvidence, FitEvidence, FitPairEvidence, SliceEvidence, compute_proposal_digest,
    open_store_rw,
};
use bomcad_server::{AppState, ErpStateSnapshot, ServerConfig, build_router};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};
use tower::ServiceExt;

fn sample_pump_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/pump-mount")
        .canonicalize()
        .unwrap()
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else if ty.is_file() {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn pump_copy() -> TempDir {
    let dir = tempdir().unwrap();
    copy_dir_all(&sample_pump_root(), dir.path());
    dir
}

fn app(dir: &Path) -> Router {
    build_router(AppState::open(ServerConfig::new(dir)).unwrap())
}

fn hash_tree_excluding_bomcad(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, String>) {
        let mut entries: Vec<_> = fs::read_dir(cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            if name == ".bomcad" {
                continue;
            }
            let path = entry.path();
            let ty = entry.file_type().unwrap();
            if ty.is_dir() {
                walk(base, &path, out);
            } else if ty.is_file() {
                let bytes = fs::read(&path).unwrap();
                let digest = Sha256::digest(&bytes);
                let mut hex = String::with_capacity(64);
                for b in digest {
                    use std::fmt::Write as _;
                    let _ = write!(&mut hex, "{b:02x}");
                }
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, hex);
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

async fn http_get(router: &Router, url: &str, headers: &[(&str, &str)]) -> (StatusCode, Value) {
    let mut req = Request::get(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = router
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let bytes = to_bytes(res.into_body(), 10 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    (status, body)
}

async fn http_post(
    router: &Router,
    url: &str,
    headers: &[(&str, &str)],
    payload: &Value,
) -> (StatusCode, Value) {
    let mut req = Request::post(url).header(header::CONTENT_TYPE, "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let bytes = serde_json::to_vec(payload).unwrap();
    let res = router
        .clone()
        .oneshot(req.body(Body::from(bytes)).unwrap())
        .await
        .unwrap();
    let status = res.status();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let out = to_bytes(res.into_body(), 10 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&out).unwrap();
    (status, body)
}

fn run_revisions_cli(args: &[&str]) -> (bool, Value) {
    let bin = env!("CARGO_BIN_EXE_bomcad-revisions");
    let output = Command::new(bin).args(args).output().unwrap();
    let ok = output.status.success();
    let stream = if ok { &output.stdout } else { &output.stderr };
    let parsed: Value = serde_json::from_slice(stream).unwrap_or_else(|e| {
        panic!(
            "bomcad-revisions did not emit valid JSON ({e}); status={:?}, stdout={}, stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(parsed["ok"], ok, "CLI envelope mismatch: {parsed}");
    (ok, parsed)
}

fn sample_proposal_bundle() -> Value {
    json!({
        "agent_name": "pump-bracket-worker",
        "summary": "Thicken PM-0003 bracket foot from 4.0 mm to 6.0 mm and re-verify clearance, PETG slice, and unit cost.",
        "rationale": "Increasing foot thickness by 2 mm cuts cantilevered deflection while keeping pump-on-bracket clearance at 0.20 mm and cover clearance >= 1.50 mm.",
        "affected_files": [
            "pump_mount.py",
            "cad/pump-mount.mesh",
            "cad/bracket.stl",
            "prints/bracket.gcode.3mf",
            "parts.json",
            "docs/assembly.pdf"
        ],
        "fit": {
            "status": "fits",
            "summary": "All declared fits and geometry rules pass at 6.0 mm foot thickness.",
            "min_clearance_mm": 0.2,
            "target_range_mm": "0.05..0.30 mm",
            "interference_mm3": 0.0,
            "pairs": [
                { "a": "pump", "b": "bracket", "gap_mm": 0.2, "state": "fits" },
                { "a": "cover", "b": "pump", "gap_mm": 1.5, "state": "pass" }
            ]
        },
        "slice": {
            "status": "current",
            "summary": "Sliced offline in BambuStudio 02.08.02.61 for A1 mini 0.4 mm nozzle PETG.",
            "printer": "Bambu Lab A1 mini 0.4 nozzle",
            "material": "Bambu PETG Basic",
            "layers": 164,
            "print_time_minutes": 41.2,
            "filament_grams": 11.4,
            "slice_fresh": true
        },
        "cost": {
            "status": "within_budget",
            "summary": "Additional 2.4 g PETG adds $0.06 per bracket.",
            "currency": "USD",
            "current_unit_cost": 52.62,
            "proposed_unit_cost": 52.68,
            "delta_unit_cost": 0.06,
            "tooling_cost": 0.0,
            "lead_time_days": 1,
            "notes": "No new purchased fasteners required."
        }
    })
}

fn write_proposal_file(dir: &TempDir, name: &str, value: &Value) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    path
}

#[tokio::test]
async fn pump_bracket_full_http_and_cli_lifecycle_preserves_source_files() {
    let dir = pump_copy();
    let scratch = tempdir().unwrap();
    let before_hashes = hash_tree_excluding_bomcad(dir.path());
    let router = app(dir.path());
    let eng = &[
        ("X-Bomcad-Role", "engineer"),
        ("X-Bomcad-Actor", "alice-eng"),
    ];

    // 1. Initial GET returns empty queue and does NOT create `.bomcad/` or `revisions.sqlite`.
    let (st, body) = http_get(&router, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["data"]["project"], "Pump mount");
    assert_eq!(body["data"]["part"]["id"], "PM-0003");
    assert_eq!(body["data"]["applies_changes"], false);
    assert_eq!(body["data"]["counts"]["total"], 0);
    assert_eq!(body["data"]["requests"], json!([]));
    assert!(!dir.path().join(".bomcad").exists());

    // HTTP action "propose" is forbidden for operator HTTP (and must not create `.bomcad/`).
    let (st, body) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({ "action": "propose", "part": "PM-0003" }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(!dir.path().join(".bomcad").exists());

    // 2. Operator creates a revision request on PM-0003.
    let (st, created) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "request",
            "part": "PM-0003",
            "prompt": "Thicken bracket foot from 4 mm to 6 mm",
            "constraints": "Keep pump clearance >= 0.20 mm and PETG filament <= 15 g"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    assert_eq!(created["data"]["applies_changes"], false);
    let req = &created["data"]["request"];
    let req_id = req["id"].as_str().unwrap().to_string();
    assert!(req_id.starts_with("REV-"));
    assert_eq!(req["part_id"], "PM-0003");
    assert_eq!(req["part_name"], "Bracket");
    assert_eq!(req["status"], "pending");
    assert_eq!(req["version"], 1);
    assert_eq!(req["requested_by"], "alice-eng");
    assert_eq!(req["requested_role"], "engineer");
    assert_eq!(req["history"].as_array().unwrap().len(), 1);
    assert_eq!(req["history"][0]["event_type"], "requested");

    // 3. Local agent CLI polls pending/list/show strictly read-only.
    let proj_str = dir.path().to_str().unwrap();
    let (ok, pending) = run_revisions_cli(&["pending", "--project", proj_str, "--part", "PM-0003"]);
    assert!(ok, "{pending}");
    assert_eq!(pending["data"]["applies_changes"], false);
    assert_eq!(pending["data"]["count"], 1);
    assert_eq!(pending["data"]["requests"][0]["id"], req_id);

    let (ok, listed) = run_revisions_cli(&[
        "list",
        "--project",
        proj_str,
        "--part",
        "PM-0003",
        "--status",
        "pending",
    ]);
    assert!(ok, "{listed}");
    assert_eq!(listed["data"]["count"], 1);

    let (ok, shown) = run_revisions_cli(&["show", "--project", proj_str, "--id", &req_id]);
    assert!(ok, "{shown}");
    assert_eq!(shown["data"]["request"]["version"], 1);

    // 4. Local agent CLI attaches structured proposal via `--proposal-json`.
    let proposal_path = write_proposal_file(&scratch, "proposal.json", &sample_proposal_bundle());
    let (ok, proposed) = run_revisions_cli(&[
        "propose",
        "--project",
        proj_str,
        "--id",
        &req_id,
        "--expected-version",
        "1",
        "--proposal-json",
        proposal_path.to_str().unwrap(),
    ]);
    assert!(ok, "{proposed}");
    assert_eq!(proposed["data"]["applies_changes"], false);
    let prop_req = &proposed["data"]["request"];
    assert_eq!(prop_req["status"], "proposed");
    assert_eq!(prop_req["version"], 2);
    let proposal_id = prop_req["proposal_id"].as_str().unwrap().to_string();
    let proposal_digest = prop_req["proposal_digest"].as_str().unwrap().to_string();
    assert!(proposal_id.starts_with("PROP-"));
    assert_eq!(proposal_digest.len(), 64);

    // Verify canonical SHA-256 content_digest matches `bomcad_server::revisions::compute_proposal_digest`.
    let expected_digest = compute_proposal_digest(
        &req_id,
        "PM-0003",
        1,
        "pump-bracket-worker",
        "Thicken PM-0003 bracket foot from 4.0 mm to 6.0 mm and re-verify clearance, PETG slice, and unit cost.",
        "Increasing foot thickness by 2 mm cuts cantilevered deflection while keeping pump-on-bracket clearance at 0.20 mm and cover clearance >= 1.50 mm.",
        &[
            "pump_mount.py".into(),
            "cad/pump-mount.mesh".into(),
            "cad/bracket.stl".into(),
            "prints/bracket.gcode.3mf".into(),
            "parts.json".into(),
            "docs/assembly.pdf".into(),
        ],
        &Some(FitEvidence {
            status: "fits".into(),
            summary: "All declared fits and geometry rules pass at 6.0 mm foot thickness.".into(),
            min_clearance_mm: Some(0.2),
            target_range_mm: Some("0.05..0.30 mm".into()),
            interference_mm3: Some(0.0),
            pairs: vec![
                FitPairEvidence {
                    a: "pump".into(),
                    b: "bracket".into(),
                    gap_mm: Some(0.2),
                    state: Some("fits".into()),
                },
                FitPairEvidence {
                    a: "cover".into(),
                    b: "pump".into(),
                    gap_mm: Some(1.5),
                    state: Some("pass".into()),
                },
            ],
        }),
        &Some(SliceEvidence {
            status: "current".into(),
            summary: "Sliced offline in BambuStudio 02.08.02.61 for A1 mini 0.4 mm nozzle PETG."
                .into(),
            printer: Some("Bambu Lab A1 mini 0.4 nozzle".into()),
            material: Some("Bambu PETG Basic".into()),
            layers: Some(164),
            print_time_minutes: Some(41.2),
            filament_grams: Some(11.4),
            slice_fresh: Some(true),
        }),
        &Some(CostEvidence {
            status: "within_budget".into(),
            summary: "Additional 2.4 g PETG adds $0.06 per bracket.".into(),
            currency: Some("USD".into()),
            current_unit_cost: Some(52.62),
            proposed_unit_cost: Some(52.68),
            delta_unit_cost: Some(0.06),
            tooling_cost: Some(0.0),
            lead_time_days: Some(1),
            notes: Some("No new purchased fasteners required.".into()),
        }),
    );
    assert_eq!(proposal_digest, expected_digest);

    // 5. HTTP GET reflects the verified proposal with Fit/Slice/Cost evidence.
    let (st, queue) = http_get(&router, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::OK, "{queue}");
    assert_eq!(queue["data"]["counts"]["proposed"], 1);
    let latest = &queue["data"]["requests"][0]["latest_proposal"];
    assert_eq!(latest["id"], proposal_id);
    assert_eq!(latest["content_digest"], proposal_digest);
    assert_eq!(latest["fit"]["min_clearance_mm"], 0.2);
    assert_eq!(latest["slice"]["layers"], 164);
    assert_eq!(latest["cost"]["delta_unit_cost"], 0.06);

    // 6. Approve guards: require `confirm: true`, matching `expected_version`, `proposal_id`, and `proposal_digest`.
    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "proposal_id": proposal_id,
            "proposal_digest": proposal_digest
        }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "approve without confirm must 400");

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "confirm": false,
            "proposal_id": proposal_id,
            "proposal_digest": proposal_digest
        }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "approve with confirm:false must 400");

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 1,
            "confirm": true,
            "proposal_id": proposal_id,
            "proposal_digest": proposal_digest
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale expected_version must 409");

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "confirm": true,
            "proposal_digest": "not-valid-hex"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "malformed proposal_digest must 400");

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "confirm": true,
            "proposal_id": proposal_id,
            "proposal_digest": "0000000000000000000000000000000000000000000000000000000000000000"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "mismatched proposal_digest must 409");

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "confirm": true,
            "proposal_id": "PROP-different",
            "proposal_digest": proposal_digest
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "mismatched proposal_id must 409");

    // 7. Confirmed approve with matching digest succeeds and records `applies_changes == false`.
    let (st, approved) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "confirm": true,
            "proposal_id": proposal_id,
            "proposal_digest": proposal_digest,
            "note": "Clearance and slice look good; will apply in CAD repo."
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["data"]["applies_changes"], false);
    assert_eq!(approved["data"]["request"]["status"], "approved");
    assert_eq!(approved["data"]["request"]["version"], 3);
    assert_eq!(approved["data"]["request"]["decision_by"], "alice-eng");
    assert_eq!(approved["data"]["request"]["decision_role"], "engineer");
    let event_types: Vec<&str> = approved["data"]["request"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ev| ev["event_type"].as_str().unwrap())
        .collect();
    assert_eq!(event_types, vec!["requested", "proposed", "approved"]);

    // 8. Every single project source file outside `.bomcad/` MUST remain byte-identical!
    let after_hashes = hash_tree_excluding_bomcad(dir.path());
    assert_eq!(
        before_hashes, after_hashes,
        "revision approval must never mutate project source files"
    );
}

#[tokio::test]
async fn tampered_proposal_fails_closed_422_before_commit_without_persisting_decision() {
    let dir = pump_copy();
    let scratch = tempdir().unwrap();
    let router = app(dir.path());
    let eng = &[("X-Bomcad-Role", "engineer")];

    let (st, created) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "request",
            "part": "PM-0003",
            "prompt": "Thicken bracket foot to 6 mm"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let req_id = created["data"]["request"]["id"].as_str().unwrap().to_string();

    let proposal_path = write_proposal_file(&scratch, "proposal.json", &sample_proposal_bundle());
    let (ok, proposed) = run_revisions_cli(&[
        "propose",
        "--project",
        dir.path().to_str().unwrap(),
        "--id",
        &req_id,
        "--expected-version",
        "1",
        "--proposal-json",
        proposal_path.to_str().unwrap(),
    ]);
    assert!(ok, "{proposed}");
    let proposal_id = proposed["data"]["request"]["proposal_id"]
        .as_str()
        .unwrap()
        .to_string();
    let proposal_digest = proposed["data"]["request"]["proposal_digest"]
        .as_str()
        .unwrap()
        .to_string();

    // Tamper the stored proposal summary directly in SQLite (digest no longer matches content).
    let db_path = dir.path().join(".bomcad/revisions.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        let rows = conn
            .execute(
                "UPDATE revision_proposals SET summary = 'TAMPERED SUMMARY' WHERE id = ?1",
                rusqlite::params![proposal_id],
            )
            .unwrap();
        assert_eq!(rows, 1);
    }

    let assert_db_still_proposed = || {
        let conn = Connection::open(&db_path).unwrap();
        let (status, version, decision_by): (String, i64, Option<String>) = conn
            .query_row(
                "SELECT status, version, decision_by FROM revision_requests WHERE id = ?1",
                rusqlite::params![req_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "proposed", "tampered DB row must remain proposed");
        assert_eq!(version, 2, "tampered DB row version must not increment");
        assert!(decision_by.is_none(), "decision_by must remain NULL");
        let ev_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM revision_events WHERE request_id = ?1",
                rusqlite::params![req_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ev_count, 2, "no decision event may be committed on 422");
    };

    // Approve MUST fail with 422 BEFORE committing.
    let (st, err) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "confirm": true,
            "proposal_id": proposal_id,
            "proposal_digest": proposal_digest
        }),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_db_still_proposed();

    // Reject MUST fail with 422 BEFORE committing.
    let (st, err) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "reject",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "reason": "Rejecting tampered proposal"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_db_still_proposed();

    // Withdraw MUST fail with 422 BEFORE committing.
    let (st, err) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "withdraw",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "reason": "Withdrawing tampered proposal"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_db_still_proposed();

    // GET and CLI `show` also fail closed on tampered proposal digest.
    let (st, _) = http_get(&router, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (ok, cli_err) = run_revisions_cli(&[
        "show",
        "--project",
        dir.path().to_str().unwrap(),
        "--id",
        &req_id,
    ]);
    assert!(!ok, "CLI show must fail closed on tampered proposal: {cli_err}");
}

#[tokio::test]
async fn reject_correct_repropose_withdraw_and_cas_conflicts() {
    let dir = pump_copy();
    let scratch = tempdir().unwrap();
    let router = app(dir.path());
    let eng = &[("X-Bomcad-Role", "engineer")];
    let proj_str = dir.path().to_str().unwrap();

    // Create using alias `"create"`.
    let (st, created) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "create",
            "part": "PM-0003",
            "prompt": "Thicken bracket foot to 6 mm"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    let req_id = created["data"]["request"]["id"].as_str().unwrap().to_string();

    // CLI propose rejects stale expected_version with CAS error.
    let prop1 = write_proposal_file(&scratch, "prop1.json", &sample_proposal_bundle());
    let (ok, cas_err) = run_revisions_cli(&[
        "propose",
        "--project",
        proj_str,
        "--id",
        &req_id,
        "--expected-version",
        "99",
        "--proposal-json",
        prop1.to_str().unwrap(),
    ]);
    assert!(!ok, "stale CLI expected-version must fail: {cas_err}");

    // Valid CLI propose transitions v1 -> v2 (proposed).
    let (ok, _) = run_revisions_cli(&[
        "propose",
        "--project",
        proj_str,
        "--id",
        &req_id,
        "--expected-version",
        "1",
        "--proposal-json",
        prop1.to_str().unwrap(),
    ]);
    assert!(ok);

    // Reject requires a non-empty reason (400) and matching expected_version (409).
    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "reject",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2
        }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "reject",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 1,
            "reason": "Stale version"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Valid reject transitions v2 -> v3 (rejected).
    let (st, rejected) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "reject",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 2,
            "reason": "Try 5.0 mm instead to save print time"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["data"]["request"]["status"], "rejected");
    assert_eq!(rejected["data"]["request"]["version"], 3);

    // Approving a rejected request returns 409.
    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "approve",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 3,
            "confirm": true
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Operator corrects the request (using alias `"update"`) -> v4 (pending), clearing active proposal.
    let (st, corrected) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "update",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 3,
            "prompt": "Thicken bracket foot from 4 mm to 5 mm",
            "note": "Revised target from 6 mm down to 5 mm"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{corrected}");
    assert_eq!(corrected["data"]["request"]["status"], "pending");
    assert_eq!(corrected["data"]["request"]["version"], 4);
    assert!(corrected["data"]["request"]["proposal_id"].is_null());
    assert!(corrected["data"]["request"]["latest_proposal"].is_null());

    // Local agent supplies proposal #2 via CLI -> v5 (proposed), preserving proposal #1 in history.
    let mut prop2_json = sample_proposal_bundle();
    prop2_json["summary"] = json!("Thicken PM-0003 bracket foot from 4.0 mm to 5.0 mm.");
    let prop2 = write_proposal_file(&scratch, "prop2.json", &prop2_json);
    let (ok, proposed2) = run_revisions_cli(&[
        "propose",
        "--project",
        proj_str,
        "--id",
        &req_id,
        "--expected-version",
        "4",
        "--proposal-json",
        prop2.to_str().unwrap(),
    ]);
    assert!(ok, "{proposed2}");
    assert_eq!(proposed2["data"]["request"]["version"], 5);
    assert_eq!(
        proposed2["data"]["request"]["proposals"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        proposed2["data"]["request"]["latest_proposal"]["proposal_number"],
        2
    );

    // Withdraw transitions v5 -> v6 (withdrawn); further mutations return 409.
    let (st, withdrawn) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "withdraw",
            "part": "PM-0003",
            "id": req_id,
            "expected_version": 5,
            "reason": "Moving to machined aluminum bracket instead"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{withdrawn}");
    assert_eq!(withdrawn["data"]["request"]["status"], "withdrawn");
    assert_eq!(withdrawn["data"]["request"]["version"], 6);
    assert_eq!(withdrawn["data"]["applies_changes"], false);

    for action_body in [
        json!({ "action": "correct", "part": "PM-0003", "id": req_id, "expected_version": 6, "prompt": "Reopen" }),
        json!({ "action": "withdraw", "part": "PM-0003", "id": req_id, "expected_version": 6 }),
        json!({ "action": "approve", "part": "PM-0003", "id": req_id, "expected_version": 6, "confirm": true }),
    ] {
        let (st, _) = http_post(&router, "/api/engineering/revisions", eng, &action_body).await;
        assert_eq!(st, StatusCode::CONFLICT, "withdrawn state must reject {action_body}");
    }
}

#[tokio::test]
async fn strict_operator_rbac_scope_and_vault_denials() {
    let dir = pump_copy();
    let companies = ["DE01", "US01"]
        .into_iter()
        .map(|code| CompanyProfile {
            code: CompanyCode::from(code),
            legal_name: code.into(),
            country_iso2: "US".into(),
            functional_currency: Currency::USD,
            tax_id: String::new(),
            fiscal_year_start_month: 1,
            erp_origin: ErpOrigin::SapS4Hana,
        })
        .collect();
    let state_snap = ErpStateSnapshot {
        companies,
        ..Default::default()
    };
    fs::create_dir_all(dir.path().join("state")).unwrap();
    fs::write(
        dir.path().join("state/erp_state.json"),
        serde_json::to_vec(&state_snap).unwrap(),
    )
    .unwrap();

    let router = app(dir.path());
    let req_payload = json!({
        "action": "request",
        "part": "PM-0003",
        "prompt": "Check RBAC gate"
    });

    // Headerless, agent, engineer+agent, non-engineer roles, partial company, and plant-scoped actors -> 403!
    let forbidden_cases: &[(&str, &[(&str, &str)])] = &[
        ("headerless", &[]),
        ("agent", &[("X-Bomcad-Role", "agent")]),
        ("engineer+agent", &[("X-Bomcad-Role", "engineer,agent")]),
        ("auditor", &[("X-Bomcad-Role", "auditor")]),
        ("buyer", &[("X-Bomcad-Role", "buyer")]),
        ("planner", &[("X-Bomcad-Role", "planner")]),
        ("accountant", &[("X-Bomcad-Role", "accountant")]),
        (
            "partial company",
            &[("X-Bomcad-Role", "engineer"), ("X-Bomcad-Companies", "DE01")],
        ),
        (
            "plant scoped",
            &[("X-Bomcad-Role", "engineer"), ("X-Bomcad-Plants", "US-01")],
        ),
    ];

    for (label, hdrs) in forbidden_cases {
        let (st_get, body_get) =
            http_get(&router, "/api/engineering/revisions?part=PM-0003", hdrs).await;
        assert_eq!(
            st_get, StatusCode::FORBIDDEN,
            "GET revisions must reject {label}: {body_get}"
        );
        let (st_post, body_post) =
            http_post(&router, "/api/engineering/revisions", hdrs, &req_payload).await;
        assert_eq!(
            st_post, StatusCode::FORBIDDEN,
            "POST revisions must reject {label}: {body_post}"
        );
    }

    // Invalid role returns 400.
    let (st, _) = http_get(
        &router,
        "/api/engineering/revisions?part=PM-0003",
        &[("X-Bomcad-Role", "not-a-role")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Explicit engineer with full company scope and explicit admin are permitted.
    let (st, _) = http_get(
        &router,
        "/api/engineering/revisions?part=PM-0003",
        &[
            ("X-Bomcad-Role", "engineer"),
            ("X-Bomcad-Companies", "DE01,US01"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = http_get(
        &router,
        "/api/engineering/revisions?part=PM-0003",
        &[("X-Bomcad-Role", "admin")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Unknown part -> 404; unknown JSON field -> 400.
    let (st, _) = http_get(
        &router,
        "/api/engineering/revisions?part=PM-9999",
        &[("X-Bomcad-Role", "engineer")],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        &[("X-Bomcad-Role", "engineer")],
        &json!({
            "action": "request",
            "part": "PM-0003",
            "prompt": "Valid prompt",
            "rogue_field": true
        }),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Books vault (`vault.json`) blocks both HTTP (403) and CLI!
    fs::write(dir.path().join("vault.json"), "{}").unwrap();
    let (st, _) = http_get(
        &router,
        "/api/engineering/revisions?part=PM-0003",
        &[("X-Bomcad-Role", "admin")],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = http_post(
        &router,
        "/api/engineering/revisions",
        &[("X-Bomcad-Role", "admin")],
        &req_payload,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (ok, _) = run_revisions_cli(&["pending", "--project", dir.path().to_str().unwrap()]);
    assert!(!ok, "CLI must refuse Books vault.json directory");
}

#[cfg(unix)]
#[tokio::test]
async fn unix_permissions_wal_sidecars_readonly_open_and_symlink_confinement() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    // 1. Pre-existing loose `.bomcad/` (0o755) is tightened to 0o700 and DB + WAL/SHM sidecars to 0o600.
    let dir = pump_copy();
    let dot_bomcad = dir.path().join(".bomcad");
    fs::create_dir(&dot_bomcad).unwrap();
    fs::set_permissions(&dot_bomcad, fs::Permissions::from_mode(0o755)).unwrap();

    let state = AppState::open(ServerConfig::new(dir.path())).unwrap();
    let router = build_router(state.clone());
    let eng = &[("X-Bomcad-Role", "engineer")];

    let (st, created) = http_post(
        &router,
        "/api/engineering/revisions",
        eng,
        &json!({
            "action": "request",
            "part": "PM-0003",
            "prompt": "Check 0o700/0o600 permissions"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    let req_id = created["data"]["request"]["id"].as_str().unwrap().to_string();

    let dir_mode = fs::symlink_metadata(&dot_bomcad).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "pre-existing .bomcad must be tightened to 0o700");

    let db_path = dot_bomcad.join("revisions.sqlite");
    let db_mode = fs::symlink_metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(db_mode, 0o600, "revisions.sqlite must be 0o600");

    // Hold an active WAL connection open via `open_store_rw` so `-wal` and `-shm` are live on disk,
    // verify both exist and are strictly 0o600 after WAL init and write.
    {
        let conn = open_store_rw(dir.path()).unwrap();
        let (st, _) = http_post(
            &router,
            "/api/engineering/revisions",
            eng,
            &json!({
                "action": "correct",
                "part": "PM-0003",
                "id": req_id,
                "expected_version": 1,
                "prompt": "Trigger active WAL write while connection is open"
            }),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let wal_path = dot_bomcad.join("revisions.sqlite-wal");
        let shm_path = dot_bomcad.join("revisions.sqlite-shm");
        assert!(wal_path.is_file(), "WAL sidecar should exist while connection is open");
        assert!(shm_path.is_file(), "SHM sidecar should exist while connection is open");
        assert_eq!(
            fs::symlink_metadata(&wal_path).unwrap().permissions().mode() & 0o777,
            0o600,
            "revisions.sqlite-wal must be 0o600"
        );
        assert_eq!(
            fs::symlink_metadata(&shm_path).unwrap().permissions().mode() & 0o777,
            0o600,
            "revisions.sqlite-shm must be 0o600"
        );
        drop(conn);
    }

    // `preserve_private_permissions` on a private (0o700) workspace tightens loosened revisions.sqlite*.
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&db_path, fs::Permissions::from_mode(0o644)).unwrap();
    state.preserve_private_permissions();
    assert_eq!(
        fs::symlink_metadata(&db_path).unwrap().permissions().mode() & 0o777,
        0o600,
        "preserve_private_permissions must tighten revisions.sqlite"
    );

    // 2. Read-only DB & directory: HTTP GET and CLI pending/list/show open strictly SQLITE_OPEN_READ_ONLY!
    fs::set_permissions(&db_path, fs::Permissions::from_mode(0o400)).unwrap();
    fs::set_permissions(&dot_bomcad, fs::Permissions::from_mode(0o500)).unwrap();

    let (st, ro_get) = http_get(&router, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::OK, "GET must succeed on read-only DB: {ro_get}");
    assert_eq!(ro_get["data"]["requests"][0]["id"], req_id);

    let proj_str = dir.path().to_str().unwrap();
    let (ok_p, out_p) = run_revisions_cli(&["pending", "--project", proj_str, "--part", "PM-0003"]);
    assert!(ok_p, "CLI pending must succeed on read-only DB: {out_p}");
    let (ok_l, out_l) = run_revisions_cli(&["list", "--project", proj_str]);
    assert!(ok_l, "CLI list must succeed on read-only DB: {out_l}");
    let (ok_s, out_s) = run_revisions_cli(&["show", "--project", proj_str, "--id", &req_id]);
    assert!(ok_s, "CLI show must succeed on read-only DB: {out_s}");

    // Restore writable permissions so TempDir cleanup succeeds cleanly.
    fs::set_permissions(&dot_bomcad, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600)).unwrap();

    // 3. Symlink fail-closed: symlinked `.bomcad/`, symlinked DB, symlinked `-wal`, symlinked `--proposal-json`.
    let outside = tempdir().unwrap();

    // 3a. Symlinked `.bomcad` directory
    let sym_dir_proj = pump_copy();
    let outside_dir = outside.path().join("external_bomcad");
    fs::create_dir(&outside_dir).unwrap();
    symlink(&outside_dir, sym_dir_proj.path().join(".bomcad")).unwrap();
    let r_sym_dir = app(sym_dir_proj.path());
    let (st, _) = http_get(&r_sym_dir, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = http_post(
        &r_sym_dir,
        "/api/engineering/revisions",
        eng,
        &json!({ "action": "request", "part": "PM-0003", "prompt": "Symlink dir" }),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (ok, _) = run_revisions_cli(&["pending", "--project", sym_dir_proj.path().to_str().unwrap()]);
    assert!(!ok, "CLI must reject symlinked .bomcad dir");

    // 3b. Symlinked `revisions.sqlite` file
    let sym_db_proj = pump_copy();
    fs::create_dir(sym_db_proj.path().join(".bomcad")).unwrap();
    let outside_db = outside.path().join("external.sqlite");
    fs::write(&outside_db, b"").unwrap();
    symlink(
        &outside_db,
        sym_db_proj.path().join(".bomcad/revisions.sqlite"),
    )
    .unwrap();
    let r_sym_db = app(sym_db_proj.path());
    let (st, _) = http_get(&r_sym_db, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = http_post(
        &r_sym_db,
        "/api/engineering/revisions",
        eng,
        &json!({ "action": "request", "part": "PM-0003", "prompt": "Symlink db" }),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3c. Symlinked `revisions.sqlite-wal` sidecar
    let sym_wal_proj = pump_copy();
    let r_sym_wal = app(sym_wal_proj.path());
    let (st, _) = http_post(
        &r_sym_wal,
        "/api/engineering/revisions",
        eng,
        &json!({ "action": "request", "part": "PM-0003", "prompt": "Seed before wal symlink" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let outside_wal = outside.path().join("evil-wal");
    fs::write(&outside_wal, b"").unwrap();
    let wal_link = sym_wal_proj.path().join(".bomcad/revisions.sqlite-wal");
    let _ = fs::remove_file(&wal_link);
    symlink(&outside_wal, &wal_link).unwrap();
    let (st, _) = http_get(&r_sym_wal, "/api/engineering/revisions?part=PM-0003", eng).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (ok, _) = run_revisions_cli(&["pending", "--project", sym_wal_proj.path().to_str().unwrap()]);
    assert!(!ok, "CLI must reject symlinked WAL sidecar");

    // 3d. Symlinked `--proposal-json` file rejected by CLI
    let real_prop = write_proposal_file(&outside, "real_prop.json", &sample_proposal_bundle());
    let sym_prop = outside.path().join("sym_prop.json");
    symlink(&real_prop, &sym_prop).unwrap();
    let (ok, _) = run_revisions_cli(&[
        "propose",
        "--project",
        proj_str,
        "--id",
        &req_id,
        "--expected-version",
        "2",
        "--proposal-json",
        sym_prop.to_str().unwrap(),
    ]);
    assert!(!ok, "CLI must refuse symlinked --proposal-json");
}
