//! HTTP routes exposing the portable per-customer private SQLite Books workspace (`bomcad-books`).
//!
//! Mounts cleanly under `/api/books/*`:
//! - `GET  /api/books/vaults` — lists private Books vaults hosted under `<workspace>/.bomcad/books-vaults/`
//! - `POST /api/books/op/{op}` — RBAC-enforced dispatcher for all `books.*` operations
//! - `GET  /api/books/invoice/{id}/pdf?vault=` — live domestic Invoice PDF (`application/pdf`)
//! - `GET  /api/books/attachment/{id}?vault=` — owner-opened private receipt/statement attachment
//! - `GET  /api/books/vault/download?vault=` — 1-click portable `.tar.gz` vault backup download

use std::fs;
use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bomcad_books::{BooksWorkspace, dispatch_json, render_domestic_invoice_pdf};
use bomcad_erp_core::{ErpError, Permission, Role};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::rbac::{authorize_any_company, extract_actor_for_state};
use crate::state::AppState;

type ApiResult = Result<(StatusCode, Json<Value>), (StatusCode, Json<Value>)>;

fn ok_json<T: serde::Serialize>(data: T) -> ApiResult {
    Ok((StatusCode::OK, Json(json!({ "ok": true, "data": data }))))
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

fn map_erp_err(err: ErpError) -> (StatusCode, Json<Value>) {
    let status = match &err {
        ErpError::Unauthorized { .. } => StatusCode::FORBIDDEN,
        ErpError::NotFound(_) => StatusCode::NOT_FOUND,
        ErpError::ConcurrencyConflict { .. } => StatusCode::CONFLICT,
        ErpError::Validation(_)
        | ErpError::InvalidCurrency(_)
        | ErpError::CurrencyMismatch { .. }
        | ErpError::DimensionMismatch { .. }
        | ErpError::UnknownUnit(_)
        | ErpError::UnbalancedJournal { .. }
        | ErpError::ClosedPeriod { .. }
        | ErpError::MissingFxRate { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        ErpError::Io(_) | ErpError::Serialization(_) | ErpError::Storage(_) | ErpError::Sqlite(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    err_json(status, err.to_string())
}

/// Attaches all `/api/books/*` routes onto the main Axum router.
pub fn attach_books_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/books/vaults", get(api_books_list_vaults))
        .route("/api/books/op/{op}", post(api_books_op))
        .route("/api/books/invoice/{id}/pdf", get(api_books_invoice_pdf))
        .route("/api/books/attachment/{id}", get(api_books_attachment))
        .route("/api/books/vault/download", get(api_books_vault_download))
}

fn vaults_root(state: &AppState) -> PathBuf {
    state.inner.workspace.join(".bomcad").join("books-vaults")
}

fn ensure_confined_child(root: &Path, candidate: &Path) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let canon_root = root
        .canonicalize()
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if candidate.exists() {
        let canon = candidate
            .canonicalize()
            .map_err(|e| err_json(StatusCode::BAD_REQUEST, e.to_string()))?;
        if !canon.starts_with(&canon_root) {
            return Err(err_json(
                StatusCode::BAD_REQUEST,
                "path escapes server-controlled Books directory",
            ));
        }
        return Ok(canon);
    }
    Ok(canon_root.join(
        candidate
            .file_name()
            .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "invalid confined path"))?,
    ))
}

/// Confines a user-supplied vault slug cleanly inside `<workspace>/.bomcad/books-vaults/<slug>`
/// (or `<workspace>` itself when `allow_dot_root` is true and `<workspace>/vault.json` exists).
fn resolve_confined_vault_path(
    state: &AppState,
    raw_slug: &str,
    allow_dot_root: bool,
) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let slug = raw_slug.trim();
    if slug.is_empty() {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "missing `vault` slug (e.g. 'pump-shop-june-2026')",
        ));
    }
    if slug == "." {
        if allow_dot_root && state.inner.workspace.join("vault.json").is_file() {
            return Ok(state.inner.workspace.clone());
        }
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            "use a named private vault slug (e.g. 'pump-shop-june-2026')",
        ));
    }
    if slug.contains('/')
        || slug.contains('\\')
        || slug.contains("..")
        || slug.contains('\0')
        || !slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!("invalid private vault slug '{slug}'; use letters, digits, '-', '_'"),
        ));
    }
    let root = vaults_root(state);
    fs::create_dir_all(&root).map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = bomcad_books::set_private_dir_perms(&root);
    let _ = bomcad_books::write_private_gitignore(&root);
    ensure_confined_child(&root, &root.join(slug))
}

fn resolve_confined_export_path(
    state: &AppState,
    raw_name: &str,
) -> Result<PathBuf, (StatusCode, Json<Value>)> {
    let name = raw_name.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(err_json(
            StatusCode::BAD_REQUEST,
            format!("invalid export target name '{name}'"),
        ));
    }
    let exports = state.inner.workspace.join(".bomcad").join("books-exports");
    fs::create_dir_all(&exports)
        .map_err(|e| err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = bomcad_books::set_private_dir_perms(&exports);
    let _ = bomcad_books::write_private_gitignore(&exports);
    ensure_confined_child(&exports, &exports.join(name))
}

/// Scrubs raw host filesystem paths from HTTP responses so browser clients only ever see safe slugs,
/// filenames, and server-controlled download URLs (never arbitrary local paths).
fn scrub_host_paths(val: &mut Value) {
    match val {
        Value::Object(map) => {
            for key in [
                "vault_path",
                "sqlite_path",
                "attachments_dir",
                "archive_path",
                "export_dir",
                "vault_backup_path",
                "restored_path",
            ] {
                if let Some(Value::String(s)) = map.get(key) {
                    let basename = Path::new(s)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    map.insert(key.to_string(), Value::String(basename));
                }
            }
            if let Some(Value::Array(files)) = map.get_mut("files") {
                for f in files.iter_mut() {
                    if let Value::String(s) = f {
                        let basename = Path::new(s.as_str())
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_string();
                        *s = basename;
                    }
                }
            }
            for v in map.values_mut() {
                scrub_host_paths(v);
            }
        }
        Value::Array(arr) => {
            for v in arr.iter_mut() {
                scrub_host_paths(v);
            }
        }
        _ => {}
    }
}

fn is_mutating_books_op(op: &str) -> bool {
    !matches!(
        op,
        "books.vault.summary"
            | "books.dashboard"
            | "books.accounts.list"
            | "books.po.list"
            | "books.receipts_po.list"
            | "books.bills.list"
            | "books.builds.list"
            | "books.stock.list"
            | "books.estimates.list"
            | "books.shipments.list"
            | "books.invoices.list"
            | "books.invoices.pdf"
            | "books.statements.list"
            | "books.reconcile.status"
            | "books.receipts.list"
            | "books.attachments.read"
            | "books.tax.quote"
            | "books.reports.statements"
            | "books.quote.list"
    )
}

async fn api_books_list_vaults(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state)
        .map_err(|(s, m)| err_json(s, m))?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map(|_| ())
        .map_err(|(s, m)| err_json(s, m))?;

    let mut vaults = Vec::new();
    if state.inner.workspace.join("vault.json").is_file()
        && let Ok(ws) = BooksWorkspace::open(&state.inner.workspace)
        && let Ok(sum) = ws.summary()
    {
        vaults.push(json!({ "slug": ".", "summary": sum }));
    }

    let root = vaults_root(&state);
    if root.is_dir()
        && let Ok(entries) = fs::read_dir(&root)
    {
        let mut slugs = Vec::new();
        for e in entries.flatten() {
            if e.path().is_dir()
                && e.path().join("vault.json").is_file()
                && let Some(name) = e.file_name().to_str()
            {
                slugs.push(name.to_string());
            }
        }
        slugs.sort();
        for slug in slugs {
            if let Ok(ws) = BooksWorkspace::open(root.join(&slug))
                && let Ok(sum) = ws.summary()
            {
                vaults.push(json!({ "slug": slug, "summary": sum }));
            }
        }
    }

    for v in &mut vaults {
        scrub_host_paths(v);
    }

    ok_json(json!({
        "count": vaults.len(),
        "vaults": vaults,
    }))
}

async fn api_books_op(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(raw_op): AxumPath<String>,
    Json(mut body): Json<Value>,
) -> ApiResult {
    let actor = extract_actor_for_state(&headers, &state)
        .map_err(|(s, m)| err_json(s, m))?;
    let op = if raw_op.starts_with("books.") {
        raw_op
    } else {
        format!("books.{raw_op}")
    };

    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);

    if is_mutating_books_op(&op) {
        if actor.roles.iter().all(|r| *r == Role::Agent || *r == Role::Auditor) {
            return Err(err_json(
                StatusCode::FORBIDDEN,
                format!("role '{:?}' cannot execute mutating Books operation '{op}'", actor.roles),
            ));
        }
        authorize_any_company(&actor, Permission::PostJournal, &known, &default_co)
            .map_err(|(s, m)| err_json(s, m))?;
    } else {
        authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
            .map_err(|(s, m)| err_json(s, m))?;
    }

    let obj = body.as_object_mut().ok_or_else(|| {
        err_json(StatusCode::BAD_REQUEST, "request body must be a JSON object")
    })?;

    // Strip any raw filesystem path parameters supplied by HTTP clients before injecting confined paths.
    for forbidden in ["vault_path", "dest_path", "dest_dir", "archive_path", "export_dir"] {
        obj.remove(forbidden);
    }

    // Confine all filesystem paths strictly inside `.bomcad/books-vaults/` or `.bomcad/books-exports/`.
    if op == "books.vault.restore" {
        let archive_name = obj
            .get("archive_name")
            .and_then(Value::as_str)
            .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "missing `archive_name`"))?;
        let dest_slug = obj
            .get("dest_vault")
            .and_then(Value::as_str)
            .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "missing `dest_vault` slug"))?;
        let archive_path = resolve_confined_export_path(&state, archive_name)?;
        let dest_path = resolve_confined_vault_path(&state, dest_slug, false)?;
        obj.insert("archive_path".into(), json!(archive_path.to_string_lossy()));
        obj.insert("dest_path".into(), json!(dest_path.to_string_lossy()));
    } else {
        let slug = obj
            .get("vault")
            .and_then(Value::as_str)
            .ok_or_else(|| err_json(StatusCode::BAD_REQUEST, "missing `vault` slug"))?;
        let allow_dot = op != "books.vault.create";
        let vault_path = resolve_confined_vault_path(&state, slug, allow_dot)?;
        obj.insert("vault_path".into(), json!(vault_path.to_string_lossy()));

        if op == "books.vault.export" {
            let fname = obj
                .get("archive_name")
                .and_then(Value::as_str)
                .unwrap_or("vault-backup.tar.gz");
            let dest = resolve_confined_export_path(&state, fname)?;
            obj.insert("dest_path".into(), json!(dest.to_string_lossy()));
        } else if op == "books.export.accountant" {
            let dname = obj
                .get("export_name")
                .and_then(Value::as_str)
                .unwrap_or("accountant-package");
            let dest = resolve_confined_export_path(&state, dname)?;
            obj.insert("dest_dir".into(), json!(dest.to_string_lossy()));
        }
    }

    // Bind sign_off identity authoritatively from server-verified RBAC headers (prevent role spoofing!).
    let confirmed = obj
        .get("confirmed")
        .and_then(Value::as_bool)
        .or_else(|| obj.get("sign_off").and_then(|s| s.get("confirmed")).and_then(Value::as_bool))
        .unwrap_or(false);
    let role_str = actor
        .roles
        .first()
        .map(|r| match r {
            Role::Admin => "admin",
            Role::Accountant => "accountant",
            Role::Buyer => "buyer",
            Role::SalesRep => "sales",
            Role::Planner => "planner",
            Role::WarehouseOperator => "warehouse",
            Role::ShopFloorOperator => "shop_floor",
            Role::Auditor => "auditor",
            Role::Agent => "agent",
            _ => "admin",
        })
        .unwrap_or("admin");
    obj.insert(
        "sign_off".into(),
        json!({
            "confirmed": confirmed,
            "actor_id": actor.id,
            "display_name": actor.display_name,
            "role": role_str,
        }),
    );

    let mut result = dispatch_json(&op, body).map_err(map_erp_err)?;
    scrub_host_paths(&mut result);
    ok_json(result)
}

#[derive(Debug, Deserialize)]
struct VaultQuery {
    vault: String,
}

fn authorize_books_read(state: &AppState, headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    let actor = extract_actor_for_state(headers, state).map_err(|(s, m)| err_json(s, m))?;
    let store = state.store();
    let known = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    authorize_any_company(&actor, Permission::ReadAll, &known, &default_co)
        .map(|_| ())
        .map_err(|(s, m)| err_json(s, m))
}

async fn api_books_invoice_pdf(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(invoice_id): AxumPath<String>,
    Query(q): Query<VaultQuery>,
) -> Response {
    if let Err(e) = authorize_books_read(&state, &headers) {
        return e.into_response();
    }
    let path = match resolve_confined_vault_path(&state, &q.vault, true) {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let ws = match BooksWorkspace::open(&path) {
        Ok(w) => w,
        Err(e) => return map_erp_err(e).into_response(),
    };
    match render_domestic_invoice_pdf(&ws, &invoice_id) {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/pdf"));
            if let Ok(v) = HeaderValue::from_str(&format!("inline; filename=\"invoice-{invoice_id}.pdf\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            resp
        }
        Err(e) => map_erp_err(e).into_response(),
    }
}

async fn api_books_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(attachment_id): AxumPath<String>,
    Query(q): Query<VaultQuery>,
) -> Response {
    if let Err(e) = authorize_books_read(&state, &headers) {
        return e.into_response();
    }
    let path = match resolve_confined_vault_path(&state, &q.vault, true) {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let ws = match BooksWorkspace::open(&path) {
        Ok(w) => w,
        Err(e) => return map_erp_err(e).into_response(),
    };
    match ws.read_attachment(&attachment_id) {
        Ok((meta, bytes)) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            if let Ok(ct) = HeaderValue::from_str(&meta.mime_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            if let Ok(disp) = HeaderValue::from_str(&format!("inline; filename=\"{}\"", meta.filename)) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, disp);
            }
            resp
        }
        Err(e) => map_erp_err(e).into_response(),
    }
}

async fn api_books_vault_download(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<VaultQuery>,
) -> Response {
    if let Err(e) = authorize_books_read(&state, &headers) {
        return e.into_response();
    }
    let path = match resolve_confined_vault_path(&state, &q.vault, true) {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let ws = match BooksWorkspace::open(&path) {
        Ok(w) => w,
        Err(e) => return map_erp_err(e).into_response(),
    };
    let fname = format!("{}-vault-backup.tar.gz", sanitize_slug(Path::new(&q.vault)));
    let dest = match resolve_confined_export_path(&state, &fname) {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = ws.export_vault_backup(&dest) {
        return map_erp_err(e).into_response();
    }
    match fs::read(&dest) {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/gzip"));
            if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, disp);
            }
            resp
        }
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn sanitize_slug(p: &Path) -> String {
    let s = p.to_string_lossy();
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    if cleaned.trim_matches('-').is_empty() {
        "company".to_string()
    } else {
        cleaned.trim_matches('-').to_string()
    }
}
