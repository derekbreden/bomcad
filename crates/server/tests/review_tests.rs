use std::fs;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use bomcad_server::{AppState, ServerConfig, build_router};
use serde_json::{Value, json};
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

fn app(root: &Path) -> Router {
    build_router(AppState::open(ServerConfig::new(root)).unwrap())
}

fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn send_review(router: &Router, url: &str) -> Response {
    let req = Request::get(url)
        .header("X-Bomcad-Role", "engineer")
        .body(Body::empty())
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    res
}

async fn unwrap_ok_json(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 10 << 20).await.unwrap();
    let mut envelope: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope}");
    envelope["data"].take()
}

async fn unwrap_err(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    assert!(
        !status.is_success(),
        "expected error response, got status {status}"
    );
    let bytes = to_bytes(response.into_body(), 10 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["ok"], false, "{body}");
    assert!(body["error"].is_string(), "{body}");
    (status, body)
}

fn assert_no_host_path_leak(value: &Value, root: &Path) {
    let serialized = serde_json::to_string(value).unwrap();
    let root_str = root.to_string_lossy();
    assert!(
        !serialized.contains(root_str.as_ref()),
        "response leaked host path {root_str}: {serialized}"
    );
}

#[tokio::test]
async fn pump_mount_checks_evaluate_real_catalog_rules_fits_prints_and_solids() {
    let dir = pump_copy();
    let canonical = dir.path().canonicalize().unwrap();
    let router = app(&canonical);

    let data = unwrap_ok_json(send_review(&router, "/api/engineering/review?section=checks").await)
        .await;

    assert_no_host_path_leak(&data, &canonical);
    assert_eq!(data["project"], "Pump mount");
    assert_eq!(data["section"], "checks");

    let checks = data["checks"].as_array().unwrap();
    assert_eq!(
        checks.len(),
        8,
        "expected 1 catalog + 3 rules + 2 fits + 1 print + 1 solids: {checks:#?}"
    );

    let find_check = |id: &str| {
        checks
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("missing check {id} in {checks:#?}"))
    };

    // Catalog integrity
    let cat_chk = find_check("catalog");
    assert_eq!(cat_chk["state"], "pass");
    assert_eq!(cat_chk["evidence"]["parts_checked"], 8);

    // Real geometry rules
    let gap_chk = find_check("rule:pump-clears-the-cover-by-1-mm");
    assert_eq!(gap_chk["kind"], "rule");
    assert_eq!(gap_chk["state"], "pass", "{gap_chk}");
    assert!(gap_chk["evidence"]["value"].as_f64().unwrap() >= 1.0 - 1e-5);

    let overlap_chk = find_check("rule:no-part-cuts-into-another");
    assert_eq!(overlap_chk["state"], "pass", "{overlap_chk}");

    let move_chk = find_check("rule:pump-slides-out-20-mm-along-x");
    assert_eq!(move_chk["state"], "pass", "{move_chk}");

    // Real declared fits via bomcad_fit::measure
    let pump_fit = find_check("fit:pump-on-bracket");
    assert_eq!(pump_fit["kind"], "fit");
    assert_eq!(pump_fit["state"], "pass", "{pump_fit}");
    assert_eq!(pump_fit["verdict"], "fits");
    assert!((pump_fit["evidence"]["least_mm"].as_f64().unwrap() - 0.2).abs() < 1e-3);
    assert_eq!(pump_fit["evidence"]["note"], "Shimmed to 0.2 mm");
    assert_eq!(pump_fit["link"]["mode"], "fit");
    assert_eq!(pump_fit["link"]["a"], "pump");
    assert_eq!(pump_fit["link"]["b"], "bracket");

    let cover_fit = find_check("fit:cover-over-pump");
    assert_eq!(cover_fit["kind"], "fit");
    assert_eq!(cover_fit["state"], "pass", "{cover_fit}");

    // Real print slice currency check
    let print_chk = find_check("print:PM-0003");
    assert_eq!(print_chk["kind"], "print");
    assert_eq!(print_chk["state"], "pass", "{print_chk}");
    assert_eq!(print_chk["link"]["mode"], "print");

    // Real BOM solid coverage
    let solids_chk = find_check("solids:PM-0001");
    assert_eq!(solids_chk["kind"], "solids");
    assert_eq!(solids_chk["state"], "pass", "{solids_chk}");
    assert_eq!(solids_chk["evidence"]["unassigned"], json!([]));

    assert_eq!(data["counts"]["total"], 8);
    assert_eq!(data["counts"]["pass"], 8);
    assert_eq!(data["counts"]["fail"], 0);
    assert_eq!(data["counts"]["unmeasured"], 0);

    // Single check lookup works and unknown id returns 404
    let single = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=checks&id=catalog").await,
    )
    .await;
    assert_eq!(single["check"]["id"], "catalog");

    let (status, _) = unwrap_err(
        send_review(
            &router,
            "/api/engineering/review?section=checks&id=rule:does-not-exist",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pump_mount_changes_and_images_load_by_known_ids_only() {
    let dir = pump_copy();
    let canonical = dir.path().canonicalize().unwrap();
    let router = app(&canonical);

    let data = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=changes").await,
    )
    .await;
    assert_no_host_path_leak(&data, &canonical);
    let changes = data["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    let c = &changes[0];
    assert_eq!(c["id"], "2026-12-10-0930-thicker-foot");
    assert_eq!(c["title"], "Bracket foot thickened to 4 mm");
    assert_eq!(c["parts"][0]["id"], "PM-0003");
    assert_eq!(c["parts"][0]["name"], "Bracket");
    assert!(c["body"].as_str().unwrap().contains("3 mm foot flexed"));

    let pairs = c["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 2);
    assert_eq!(
        pairs[0]["caption"],
        "The bracket foot, 3 mm before and 4 mm after"
    );
    let before_url = pairs[0]["before_url"].as_str().unwrap();

    // Validated image bytes match disk and carry strict headers
    let img_resp = send_review(&router, before_url).await;
    assert_eq!(img_resp.status(), StatusCode::OK);
    assert_eq!(img_resp.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(img_resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        img_resp.headers()[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'"
    );
    let img_bytes = to_bytes(img_resp.into_body(), 10 << 20).await.unwrap();
    let expected =
        fs::read(canonical.join("changes/2026-12-10-0930-thicker-foot/1-before.png")).unwrap();
    assert_eq!(img_bytes.as_ref(), expected.as_slice());

    // Traversal / arbitrary paths / missing ids are rejected
    for bad_id in [
        "../parts.json",
        "2026-12-10-0930-thicker-foot/entry.md",
        "2026-12-10-0930-thicker-foot/views.json",
        "nonexistent/1-before.png",
    ] {
        let url = format!(
            "/api/engineering/review?section=change-image&id={}",
            encode_query(bad_id)
        );
        let (status, _) = unwrap_err(send_review(&router, &url).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "should deny {bad_id}");
    }
}

#[tokio::test]
async fn pump_mount_guides_list_and_serve_pdf_by_known_id_only() {
    let dir = pump_copy();
    let canonical = dir.path().canonicalize().unwrap();
    let router = app(&canonical);

    let data = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=guides").await,
    )
    .await;
    assert_no_host_path_leak(&data, &canonical);

    let guides = data["guides"].as_array().unwrap();
    assert_eq!(guides.len(), 1);
    let g = &guides[0];
    assert_eq!(g["id"], "docs-assembly");
    assert_eq!(g["title"], "Assembling the pump mount");
    assert_eq!(
        g["summary"],
        "Six steps, from the base plate to the cover."
    );
    assert_eq!(g["filename"], "assembly.pdf");
    assert_eq!(g["section"], "docs");
    assert!(g["pages"].as_u64().unwrap() >= 1);
    assert!(g["size_bytes"].as_u64().unwrap() > 1000);
    assert_eq!(
        g["pdf_url"],
        "/api/engineering/review?section=guide-pdf&id=docs-assembly"
    );

    // Serves real PDF bytes with security headers
    let pdf_resp = send_review(&router, g["pdf_url"].as_str().unwrap()).await;
    assert_eq!(pdf_resp.status(), StatusCode::OK);
    assert_eq!(pdf_resp.headers()[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(pdf_resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        pdf_resp.headers()[header::CONTENT_DISPOSITION],
        "inline; filename=\"assembly.pdf\""
    );
    assert!(
        pdf_resp.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("default-src 'none'")
    );
    let pdf_bytes = to_bytes(pdf_resp.into_body(), 10 << 20).await.unwrap();
    let disk_pdf = fs::read(canonical.join("docs/assembly.pdf")).unwrap();
    assert_eq!(pdf_bytes.as_ref(), disk_pdf.as_slice());

    // Raw paths, traversal, and missing IDs are strictly refused
    let (status, _) =
        unwrap_err(send_review(&router, "/api/engineering/review?section=guide-pdf").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    for bad_id in [
        "docs/assembly.pdf",
        "../README.md",
        "parts.json",
        ".hidden",
        "unknown-guide",
    ] {
        let url = format!(
            "/api/engineering/review?section=guide-pdf&id={}",
            encode_query(bad_id)
        );
        let (status, _) = unwrap_err(send_review(&router, &url).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "should deny {bad_id}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_hidden_files_non_pdfs_and_v4_meshes_are_refused_or_honestly_unmeasured() {
    use std::os::unix::fs::symlink;

    let other: TempDir = pump_copy();
    let dir: TempDir = pump_copy();

    // Replace guide PDF, change image, and add a hidden PDF + fake PDF
    let guide_path = dir.path().join("docs/assembly.pdf");
    fs::remove_file(&guide_path).unwrap();
    symlink(other.path().join("docs/assembly.pdf"), &guide_path).unwrap();
    fs::write(dir.path().join("docs/.secret.pdf"), b"%PDF-1.4\nsecret").unwrap();
    fs::write(
        dir.path().join("docs/not-a-pdf.pdf"),
        b"<html><script>alert(1)</script></html>",
    )
    .unwrap();

    let img_path = dir
        .path()
        .join("changes/2026-12-10-0930-thicker-foot/1-before.png");
    fs::remove_file(&img_path).unwrap();
    symlink(
        other
            .path()
            .join("changes/2026-12-10-0930-thicker-foot/1-before.png"),
        &img_path,
    )
    .unwrap();

    // Mutate mesh header from v3 to v4 (shared external payload)
    let mesh_path = dir.path().join("cad/pump-mount.mesh");
    let mut v4 = fs::read(&mesh_path).unwrap();
    let marker = v4.windows(5).position(|m| m == b"\"v\":3").unwrap();
    v4[marker + 4] = b'4';
    fs::write(&mesh_path, v4).unwrap();

    let router = app(dir.path());

    // Guides: symlinked PDF, hidden PDF, and fake HTML-as-PDF are ALL excluded!
    let guides_data = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=guides").await,
    )
    .await;
    assert_eq!(
        guides_data["guides"],
        json!([]),
        "no unsafe PDFs should be listed"
    );
    assert!(
        guides_data["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["file"] == "docs/not-a-pdf.pdf"),
        "fake PDF should be reported as a problem"
    );
    let (status, _) = unwrap_err(
        send_review(
            &router,
            "/api/engineering/review?section=guide-pdf&id=docs-assembly",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Changes: symlinked 1-before.png must be omitted & refused
    let changes_data = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=changes").await,
    )
    .await;
    assert!(changes_data["changes"][0]["pairs"][0]["before_id"].is_null());
    let (status, _) = unwrap_err(
        send_review(
            &router,
            &format!(
                "/api/engineering/review?section=change-image&id={}",
                encode_query("2026-12-10-0930-thicker-foot/1-before.png")
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Checks: v4 mesh is NOT decoded; rules/fits/solids honestly report unmeasured + limits
    let checks_data = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=checks").await,
    )
    .await;
    let limits = checks_data["limits"].as_array().unwrap();
    assert!(
        limits
            .iter()
            .any(|l| l.as_str().unwrap_or("").contains("v4")),
        "expected v4 containment limit message: {limits:?}"
    );
    let gap_chk = checks_data["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "rule:pump-clears-the-cover-by-1-mm")
        .unwrap();
    assert_eq!(gap_chk["state"], "unmeasured");
    assert!(gap_chk["reason"].as_str().unwrap().contains("v4"));
}

#[tokio::test]
async fn empty_workspace_failing_rule_and_query_strictness() {
    // 1. Blank workspace returns clean empty sections
    let blank: TempDir = tempdir().unwrap();
    let router = app(blank.path());
    let checks = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=checks").await,
    )
    .await;
    assert_eq!(checks["checks"], json!([]));
    assert_eq!(checks["counts"]["total"], 0);

    let changes = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=changes").await,
    )
    .await;
    assert_eq!(changes["changes"], json!([]));

    let guides = unwrap_ok_json(
        send_review(&router, "/api/engineering/review?section=guides").await,
    )
    .await;
    assert_eq!(guides["guides"], json!([]));

    // 2. Unknown section returns 400
    let (status, _) = unwrap_err(
        send_review(&router, "/api/engineering/review?section=secrets").await,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 3. Unknown query parameter rejected via ReviewQuery deny_unknown_fields over HTTP
    let (status, _) = unwrap_err(
        send_review(
            &router,
            "/api/engineering/review?section=guides&path=%2Fetc%2Fpasswd",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 4. Failing rule reports actual fail state (never fake pass)
    let dir: TempDir = pump_copy();
    fs::write(
        dir.path().join("bomcad.rules.toml"),
        "[[rule]]\nname = \"impossible clearance\"\ngap = [\"pump\", \"cover\"]\nmin = 500.0\n",
    )
    .unwrap();
    let router2 = app(dir.path());
    let fail_checks = unwrap_ok_json(
        send_review(&router2, "/api/engineering/review?section=checks").await,
    )
    .await;
    let impossible = fail_checks["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "rule:impossible-clearance")
        .unwrap();
    assert_eq!(impossible["state"], "fail", "{impossible}");
    assert_eq!(fail_checks["counts"]["fail"], 1);
}
