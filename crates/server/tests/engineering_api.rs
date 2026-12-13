use std::fs;
use std::path::Path;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use bomcad_erp_core::{CompanyCode, CompanyProfile, Currency, ErpOrigin};
use bomcad_server::{AppState, ErpStateSnapshot, ServerConfig, build_router};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};
use tower::ServiceExt;

fn pump() -> TempDir {
    let dir = tempdir().unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount");
    for file in [
        "bomcad.toml",
        "parts.json",
        "stock.json",
        "cad/pump-mount.mesh",
        "cad/bracket.stl",
        "prints/bracket.gcode.3mf",
    ] {
        let dest = dir.path().join(file);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(sample.join(file), dest).unwrap();
    }
    dir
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

fn pump_full() -> TempDir {
    let dir = tempdir().unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pump-mount");
    copy_dir_all(&sample, dir.path());
    dir
}

fn app(dir: &TempDir) -> Router {
    build_router(AppState::open(ServerConfig::new(dir.path())).unwrap())
}

async fn get(router: &Router, url: &str, headers: &[(&str, &str)]) -> (StatusCode, Vec<u8>) {
    let mut req = Request::get(url);
    for (key, val) in headers {
        req = req.header(*key, *val);
    }
    let res = router
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    assert_eq!(res.headers()["cache-control"], "no-store");
    (
        status,
        to_bytes(res.into_body(), 5 << 20).await.unwrap().to_vec(),
    )
}

async fn data(router: &Router, url: &str) -> Value {
    let (status, bytes) = get(router, url, &[("X-Bomcad-Role", "engineer")]).await;
    let mut body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{url} {body}");
    assert_eq!(body["ok"], true);
    body["data"].take()
}

async fn denied(router: &Router, url: &str, headers: &[(&str, &str)], expected: StatusCode) {
    let (status, bytes) = get(router, url, headers).await;
    assert_eq!(status, expected, "{url}");
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["ok"], false);
    assert!(body["error"].is_string());
    assert!(body.get("data").is_none());
}

#[tokio::test]
async fn manifest_and_model_are_linked_by_real_part_ids_and_solids() {
    let dir = pump();
    let router = app(&dir);
    let view = data(&router, "/api/engineering").await;
    assert_eq!(view["project"], "Pump mount");
    assert_eq!(view["roots"], json!(["PM-0001"]));
    let parts = view["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 8);
    assert_eq!(parts[0]["id"], "PM-0001");
    assert_eq!(parts[0]["solids"], parts[0]["scene_solids"]);
    let bracket = &parts[2];
    assert_eq!(bracket["id"], "PM-0003");
    assert_eq!(bracket["solids"], json!(["bracket"]));
    assert_eq!(bracket["scene_solids"], parts[0]["solids"]);
    assert_eq!(bracket["print"], true);
    assert_eq!(
        bracket["fits"][0],
        json!({"name": "Pump bolted to the bracket", "a": "pump", "b": "bracket"})
    );
    assert_eq!(bracket["bom"][0]["unit"], "g");
    assert_eq!(bracket["bom"][0]["quantity"], 9.0);
    assert_eq!(parts[4]["solids"].as_array().unwrap().len(), 2);
    assert_eq!(parts[0]["bom"][3]["solids"], parts[4]["solids"]);
    assert_eq!(parts[6]["model_url"], Value::Null);
    assert_eq!(parts[7]["model_url"], Value::Null);
    assert_eq!(bracket["model_url"], "/api/engineering/model?part=PM-0003");
    let (status, bytes) = get(&router, bracket["model_url"].as_str().unwrap(), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(bytes == fs::read(dir.path().join("cad/pump-mount.mesh")).unwrap());
    assert!(!dir.path().join("server.sqlite").exists());
}

#[tokio::test]
async fn fit_reads_the_selected_scene_and_print_returns_actual_layer_moves() {
    let dir = pump();
    let router = app(&dir);
    let fit = data(
        &router,
        "/api/engineering/fit?part=PM-0003&a=pump&b=bracket",
    )
    .await;
    assert!(
        (fit["gap_mm"].as_f64().unwrap() - 0.2).abs() < 1e-4,
        "{fit}"
    );
    assert_eq!(fit["point_a"].as_array().unwrap().len(), 3);
    assert_eq!(fit["point_b"].as_array().unwrap().len(), 3);
    let layer = data(&router, "/api/engineering/print?part=PM-0003&layer=1").await;
    let path = bomcad_print::PrintFile::open(&dir.path().join("prints/bracket.gcode.3mf"))
        .unwrap()
        .read(1)
        .unwrap();
    assert_eq!(layer["layers"], path.layers.len());
    assert_eq!(layer["layer"], 1);
    let moves = path.layer_moves(1).unwrap();
    let seconds = path.seconds_before(moves.end) - path.seconds_before(moves.start);
    assert_eq!(layer["seconds"], seconds);
    let first = moves
        .into_iter()
        .find(|&i| path.moves[i].extrudes() && path.moves[i].width > 0)
        .unwrap();
    let [x, y, _] = path.point(first - 1);
    let [end_x, end_y, _] = path.point(first);
    assert_eq!(layer["segments"][0], json!([x, y, end_x, end_y]));
    assert!(layer["segments"].as_array().unwrap().len() > 1);
    denied(
        &router,
        "/api/engineering/print?part=PM-0003&layer=0",
        &[],
        StatusCode::BAD_REQUEST,
    )
    .await;
    denied(
        &router,
        "/api/engineering/print?part=PM-0001&layer=1",
        &[],
        StatusCode::NOT_FOUND,
    )
    .await;
    denied(
        &router,
        "/api/engineering/fit?part=PM-0001&a=pump&b=pump",
        &[],
        StatusCode::BAD_REQUEST,
    )
    .await;
    denied(
        &router,
        "/api/engineering/fit?part=PM-0001&a=*&b=bracket",
        &[],
        StatusCode::BAD_REQUEST,
    )
    .await;
}

#[tokio::test]
async fn blank_workspace_or_broken_catalog_never_borrows_another_projects_parts() {
    let dir = tempdir().unwrap();
    let router = app(&dir);
    let empty = data(&router, "/api/engineering").await;
    assert_eq!(empty["parts"], json!([]));
    assert_eq!(empty["roots"], json!([]));
    denied(
        &router,
        "/api/engineering?path=parts.json",
        &[],
        StatusCode::BAD_REQUEST,
    )
    .await;
    denied(
        &router,
        "/api/engineering/model?part=..%2Fother%2Fcad%2Fpart.mesh",
        &[],
        StatusCode::NOT_FOUND,
    )
    .await;
    fs::write(dir.path().join("parts.json"), "{").unwrap();
    denied(
        &router,
        "/api/engineering",
        &[],
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    fs::write(dir.path().join("vault.json"), "{}").unwrap();
    denied(&router, "/api/engineering", &[], StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn every_route_needs_the_full_workspace_scope() {
    let dir = pump_full();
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
    let state = ErpStateSnapshot {
        companies,
        ..Default::default()
    };
    fs::create_dir(dir.path().join("state")).unwrap();
    fs::write(
        dir.path().join("state/erp_state.json"),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    let router = app(&dir);
    let urls = [
        "/api/engineering",
        "/api/engineering/model?part=PM-0001",
        "/api/engineering/fit?part=PM-0001&a=pump&b=bracket",
        "/api/engineering/print?part=PM-0003&layer=1",
        "/api/engineering/materials?part=PM-0001&quantity=2",
        "/api/engineering/review?section=checks",
        "/api/engineering/review?section=changes",
        "/api/engineering/review?section=guides",
        "/api/engineering/review?section=change-image&id=2026-12-10-0930-thicker-foot%2F1-before.png",
        "/api/engineering/review?section=guide-pdf&id=docs-assembly",
    ];
    for url in urls {
        denied(
            &router,
            url,
            &[("X-Bomcad-Companies", "DE01")],
            StatusCode::FORBIDDEN,
        )
        .await;
        denied(
            &router,
            url,
            &[("X-Bomcad-Role", "unknown")],
            StatusCode::BAD_REQUEST,
        )
        .await;
        denied(
            &router,
            url,
            &[("X-Bomcad-Plants", "ZZ01")],
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    for url in [
        "/api/engineering",
        "/api/engineering/review?section=checks",
        "/api/engineering/review?section=changes",
        "/api/engineering/review?section=guides",
        "/api/engineering/review?section=change-image&id=2026-12-10-0930-thicker-foot%2F1-before.png",
        "/api/engineering/review?section=guide-pdf&id=docs-assembly",
    ] {
        assert_eq!(
            get(&router, url, &[("X-Bomcad-Companies", "DE01,US01")])
                .await
                .0,
            StatusCode::OK,
            "full company scope must allow {url}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_paths_must_stay_inside_the_project_and_mesh_must_be_self_contained() {
    use std::os::unix::fs::symlink;
    let other = pump();
    let dir = pump();
    let router = app(&dir);
    for asset in ["cad/pump-mount.mesh", "prints/bracket.gcode.3mf"] {
        let path = dir.path().join(asset);
        fs::remove_file(&path).unwrap();
        symlink(other.path().join(asset), path).unwrap();
    }
    let view = data(&router, "/api/engineering").await;
    assert_eq!(view["parts"][0]["model_url"], Value::Null);
    assert_eq!(view["parts"][2]["print"], false);
    denied(
        &router,
        "/api/engineering/model?part=PM-0001",
        &[],
        StatusCode::NOT_FOUND,
    )
    .await;
    denied(
        &router,
        "/api/engineering/print?part=PM-0003&layer=1",
        &[],
        StatusCode::NOT_FOUND,
    )
    .await;
    let mesh = dir.path().join("cad/pump-mount.mesh");
    fs::remove_file(&mesh).unwrap();
    let mut v4 = fs::read(other.path().join("cad/pump-mount.mesh")).unwrap();
    let marker = v4.windows(5).position(|m| m == b"\"v\":3").unwrap();
    v4[marker + 4] = b'4';
    fs::write(mesh, v4).unwrap();
    denied(
        &router,
        "/api/engineering/model?part=PM-0001",
        &[],
        StatusCode::NOT_FOUND,
    )
    .await;
    let catalog = dir.path().join("parts.json");
    fs::remove_file(&catalog).unwrap();
    symlink(other.path().join("parts.json"), catalog).unwrap();
    denied(
        &router,
        "/api/engineering",
        &[],
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
}

#[tokio::test]
async fn build_plan_counts_assembly_stock_and_preserves_unweighed_balances() {
    let dir = pump();
    let router = app(&dir);
    let url = "/api/engineering/materials?part=PM-0001&quantity=2";
    let plan = data(&router, url).await;
    assert_eq!(plan["buildable"], 1);
    assert_eq!(plan["cost"], 105.232);
    assert_eq!(plan["currency"], "USD");
    assert_eq!(plan["unpriced"], 0);
    let row = |id| {
        plan["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["part"] == id)
            .unwrap()
    };
    let screws = row("PM-0005");
    assert_eq!(screws["supplier"], "Fastener Depot");
    assert_eq!(screws["unit_cost"], 0.084);
    assert_eq!(screws["lead_days"], 3.);
    assert_eq!(screws["need"], 4.);
    assert_eq!(screws["available"], 3.);
    assert_eq!(screws["shortage"], 1.);
    assert_eq!(screws["estimated"], true);
    let filament = row("PM-0008");
    assert_eq!(filament["need"], 18.);
    assert_eq!(filament["net_need"], 9.);
    assert_eq!(filament["unit"], "g");
    assert_eq!(filament["available"], Value::Null);
    assert_eq!(filament["shortage"], Value::Null);
    assert_eq!(row("PM-0006")["on_order"], 4.);
    fs::remove_file(dir.path().join("stock.json")).unwrap();
    let fresh = data(&router, url).await;
    assert_eq!(fresh["buildable"], Value::Null);
    assert_eq!(fresh["rows"][0]["available"], Value::Null);
    assert_eq!(fresh["cost"], 105.232);
    for suffix in [
        "part=PM-0001&quantity=0",
        "part=PM-0001&quantity=1000001",
        "part=PM-0008&quantity=1",
        "part=PM-0001&quantity=2&path=stock.json",
    ] {
        denied(
            &router,
            &format!("/api/engineering/materials?{suffix}"),
            &[],
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
}

#[tokio::test]
async fn separate_assemblies_do_not_imply_solid_names_or_supply_missing_prices() {
    let dir = pump();
    fs::write(
        dir.path().join("bomcad.toml"),
        "name = \"Reels\"\n[parts]\nfile = \"parts.json\"\n",
    )
    .unwrap();
    fs::remove_file(dir.path().join("stock.json")).unwrap();
    let catalog = json!({
        "schema": 1, "roots": ["A", "B"], "parts": [
            {"id":"A","name":"First","kind":"assembly","models":[{"file":"cad/pump-mount.mesh","solids":["base"]}],"bom":[{"part":"base","quantity":3},{"part":"steel","quantity":2}]},
            {"id":"B","name":"Other","kind":"assembly","bom":[{"part":"base","quantity":4}]},
            {"id":"base","name":"Base","kind":"bought","buy":[{"from":"Factory","price": 10}]},
            {"id":"steel","name":"Stock","kind":"bought","unit":"m"}
        ]
    });
    fs::write(
        dir.path().join("parts.json"),
        serde_json::to_vec(&catalog).unwrap(),
    )
    .unwrap();
    let router = app(&dir);
    let view = data(&router, "/api/engineering").await;
    assert_eq!(view["roots"], json!(["A", "B"]));
    assert_eq!(view["parts"][0]["solids"], json!(["base"]));
    assert_eq!(view["parts"][2]["model_url"], Value::Null);
    let plan = data(&router, "/api/engineering/materials?part=A&quantity=2").await;
    assert_eq!(plan["cost"], Value::Null);
    assert_eq!(plan["known_cost"], 60.);
    assert_eq!(plan["unpriced"], 1);
    assert_eq!(plan["currency"], Value::Null);
    assert_eq!(plan["rows"][0]["part"], "base");
    assert_eq!(plan["rows"][0]["need"], 6.);
    assert_eq!(plan["rows"][1]["part"], "steel");
    assert_eq!(plan["rows"][1]["need"], 4.);
}

#[tokio::test]
async fn review_endpoints_enforce_rbac_vault_boundary_and_no_store_headers() {
    let dir = pump_full();
    let router = app(&dir);

    let checks = data(&router, "/api/engineering/review?section=checks").await;
    assert_eq!(checks["project"], "Pump mount");
    assert_eq!(checks["counts"]["total"], 8);
    assert_eq!(checks["counts"]["pass"], 8);

    let changes = data(&router, "/api/engineering/review?section=changes").await;
    assert_eq!(changes["changes"].as_array().unwrap().len(), 1);
    let before_url = changes["changes"][0]["pairs"][0]["before_url"]
        .as_str()
        .unwrap();

    let guides = data(&router, "/api/engineering/review?section=guides").await;
    assert_eq!(guides["guides"].as_array().unwrap().len(), 1);
    let pdf_url = guides["guides"][0]["pdf_url"].as_str().unwrap();

    // Binary change-image carries strict headers + Cache-Control: no-store
    let img_res = router
        .clone()
        .oneshot(
            Request::get(before_url)
                .header("X-Bomcad-Role", "engineer")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(img_res.status(), StatusCode::OK);
    assert_eq!(img_res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(img_res.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(img_res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        img_res.headers()[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'"
    );
    let img_bytes = to_bytes(img_res.into_body(), 10 << 20).await.unwrap();
    assert!(img_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Binary guide-pdf carries strict headers + Cache-Control: no-store
    let pdf_res = router
        .clone()
        .oneshot(
            Request::get(pdf_url)
                .header("X-Bomcad-Role", "engineer")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_res.status(), StatusCode::OK);
    assert_eq!(pdf_res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(pdf_res.headers()[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(pdf_res.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        pdf_res.headers()[header::CONTENT_DISPOSITION],
        "inline; filename=\"assembly.pdf\""
    );
    assert!(
        pdf_res.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("default-src 'none'")
    );
    let pdf_bytes = to_bytes(pdf_res.into_body(), 10 << 20).await.unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-"));

    // Unknown query parameters rejected (400) with Cache-Control: no-store
    denied(
        &router,
        "/api/engineering/review?section=checks&path=parts.json",
        &[("X-Bomcad-Role", "engineer")],
        StatusCode::BAD_REQUEST,
    )
    .await;

    // Books vault boundary: presence of vault.json blocks all 5 review routes with 403
    fs::write(dir.path().join("vault.json"), "{}").unwrap();
    for url in [
        "/api/engineering/review?section=checks",
        "/api/engineering/review?section=changes",
        "/api/engineering/review?section=guides",
        before_url,
        pdf_url,
    ] {
        denied(
            &router,
            url,
            &[("X-Bomcad-Role", "engineer")],
            StatusCode::FORBIDDEN,
        )
        .await;
    }
}
