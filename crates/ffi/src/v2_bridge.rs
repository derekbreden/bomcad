//! Unified in-process `/api/v2/*` bridge (`v2.*`) intercepted in `bc_call`.
//!
//! Replaces the retired legacy `erp.*` / `erp_phase3` / `erp_workbench` / `books.*` FFI layers
//! with a single compact dispatcher that routes directly into
//! [`bomcad_server::v2::v2_nested_router`] via [`tower::ServiceExt::oneshot`] — sharing the exact
//! same fail-closed auth, multi-tenant SQLite WAL storage, Finance, Books, MRP II, Operations,
//! CAD/CNC, white-label PDF, CPA ZIP export, and ProposalBus routes as Web, Tauri, Mobile, and
//! Remote without opening a local TCP port.
//!
//! Supported `bc_call` ops:
//! - `v2.request`: dispatch an in-process HTTP request to `/api/v2/*` and return status, headers,
//!   and base64-encoded raw body bytes (supports JSON, PDF, ZIP, GZIP, and arbitrary binary).
//! - `v2.info`: return non-sensitive status metadata for the resolved v2 state root.
//! - `v2.close`: evict a cached v2 state root (or all roots) to release SQLite handles cleanly.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, Method, Request, Uri};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bomcad_server::v2::{DEFAULT_V2_PORT, V2State, v2_nested_router};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

/// Maximum in-process HTTP response body buffered across the FFI boundary (64 MiB).
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const API_V2_PREFIX: &str = "/api/v2";

type Answer = Result<Value, (&'static str, String)>;

struct V2Instance {
    state: Arc<V2State>,
    router: Router,
}

pub(crate) struct V2Bridge {
    default_root: PathBuf,
    runtime: tokio::runtime::Runtime,
    instances: Mutex<BTreeMap<PathBuf, Arc<V2Instance>>>,
}

impl V2Bridge {
    pub(crate) fn new(cache_dir: PathBuf) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .or_else(|_| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
            })
            .expect("creating Tokio runtime for bomcad-ffi v2 bridge");

        Self {
            default_root: cache_dir.join("v2-platform"),
            runtime,
            instances: Mutex::new(BTreeMap::new()),
        }
    }

    /// Answers `v2.*` requests before `Service::call`; returns `None` for any other op.
    pub(crate) fn answer(&self, request: &str) -> Option<String> {
        if !request.contains("v2.") {
            return None;
        }
        let parsed: Value = serde_json::from_str(request).ok()?;
        let fields = parsed.as_object()?;
        let op = fields.get("op")?.as_str()?;
        if !op.starts_with("v2.") {
            return None;
        }
        let started = Instant::now();
        let answer = match op {
            "v2.request" => self.handle_request(fields),
            "v2.info" => self.handle_info(fields),
            "v2.close" => self.handle_close(fields),
            other => Err(("unsupported", format!("no op named {other:?}"))),
        };
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        Some(
            match answer {
                Ok(result) => json!({
                    "ok": true,
                    "elapsed_ms": elapsed_ms,
                    "result": result,
                }),
                Err((code, message)) => json!({
                    "ok": false,
                    "elapsed_ms": elapsed_ms,
                    "error": { "code": code, "message": message },
                }),
            }
            .to_string(),
        )
    }

    fn handle_info(&self, fields: &Map<String, Value>) -> Answer {
        allow("v2.info", fields, &["data_dir", "workspace"])?;
        let root = self.resolve_root(fields)?;
        let instance = self.open_instance(&root)?;
        let tenant_count = instance
            .state
            .tenants
            .list_tenants()
            .map(|list| list.len())
            .unwrap_or(0);
        Ok(json!({
            "auth_mode": instance.state.auth_mode_label(),
            "router": API_V2_PREFIX,
            "tenant_count": tenant_count,
        }))
    }

    fn handle_close(&self, fields: &Map<String, Value>) -> Answer {
        allow("v2.close", fields, &["data_dir", "workspace"])?;
        let mut guard = self
            .instances
            .lock()
            .map_err(|_| ("internal", "v2 bridge state unavailable".to_owned()))?;
        if fields.get("data_dir").is_none() && fields.get("workspace").is_none() {
            let closed = guard.len();
            guard.clear();
            return Ok(json!({ "closed": closed }));
        }
        let root = self.resolve_root(fields)?;
        let removed = guard.remove(&root).is_some();
        Ok(json!({ "closed": usize::from(removed) }))
    }

    fn handle_request(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            "v2.request",
            fields,
            &[
                "data_dir",
                "workspace",
                "method",
                "path",
                "body",
                "body_base64",
                "headers",
                "use_local_owner",
            ],
        )?;

        let method_raw = required_text(fields, "method", "v2.request")?;
        let method = parse_method(method_raw)?;
        let raw_path = required_text(fields, "path", "v2.request")?;
        let nested_uri = parse_nested_v2_uri(raw_path)?;

        let body_text = optional_text(fields, "body")?;
        let body_b64 = optional_text(fields, "body_base64")?;
        if body_text.is_some_and(|s| !s.is_empty()) && body_b64.is_some_and(|s| !s.is_empty()) {
            return Err((
                "bad_request",
                "provide either 'body' or 'body_base64', not both".to_owned(),
            ));
        }
        let body_bytes: Vec<u8> = if let Some(b64) = body_b64.filter(|s| !s.is_empty()) {
            STANDARD
                .decode(b64)
                .map_err(|e| ("bad_request", format!("invalid body_base64: {e}")))?
        } else {
            body_text.unwrap_or_default().as_bytes().to_vec()
        };

        let use_local_owner = match fields.get("use_local_owner") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return Err((
                    "bad_request",
                    "use_local_owner must be true or false".to_owned(),
                ));
            }
        };

        let root = self.resolve_root(fields)?;
        let instance = self.open_instance(&root)?;

        let mut builder = Request::builder().method(method).uri(nested_uri);
        let mut has_auth = false;
        let mut has_cookie = false;
        let mut has_content_type = false;

        if let Some(raw_headers) = fields.get("headers") {
            match raw_headers {
                Value::Null => {}
                Value::Object(map) => {
                    for (name, val) in map {
                        let Some(value_str) = val.as_str() else {
                            return Err((
                                "bad_request",
                                format!("header {name:?} must be a string"),
                            ));
                        };
                        let lower = name.to_ascii_lowercase();
                        // Never allow legacy X-Bomcad-* spoofing headers across the v2 bridge.
                        if lower.starts_with("x-bomcad-") {
                            continue;
                        }
                        if lower == "authorization" {
                            has_auth = true;
                        } else if lower == "cookie" {
                            has_cookie = true;
                        } else if lower == "content-type" {
                            has_content_type = true;
                        }
                        let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                            ("bad_request", format!("invalid header name {name:?}"))
                        })?;
                        let header_value = HeaderValue::from_str(value_str).map_err(|_| {
                            ("bad_request", format!("invalid value for header {name:?}"))
                        })?;
                        builder = builder.header(header_name, header_value);
                    }
                }
                _ => {
                    return Err(("bad_request", "headers must be a JSON object".to_owned()));
                }
            }
        }

        if use_local_owner
            && !has_auth
            && !has_cookie
            && let Some(token) = instance.state.loopback_token()
        {
            let bearer = format!("Bearer {token}");
            let value = HeaderValue::from_str(&bearer)
                .map_err(|_| ("internal", "failed encoding local owner header".to_owned()))?;
            builder = builder.header(AUTHORIZATION, value);
        }

        if !has_content_type && !body_bytes.is_empty() {
            builder = builder.header(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }

        let request = builder
            .body(Body::from(body_bytes))
            .map_err(|e| ("bad_request", format!("invalid HTTP request: {e}")))?;

        let router = instance.router.clone();
        self.runtime.block_on(async move {
            let response = router
                .oneshot(request)
                .await
                .map_err(|e| ("internal", format!("v2 dispatch failed: {e}")))?;
            let (parts, resp_body) = response.into_parts();
            let bytes = to_bytes(resp_body, MAX_RESPONSE_BYTES)
                .await
                .map_err(|e| ("internal", format!("reading v2 response body: {e}")))?;

            let mut resp_headers = Map::new();
            for (name, value) in &parts.headers {
                if let Ok(text) = value.to_str() {
                    resp_headers.insert(name.as_str().to_owned(), Value::String(text.to_owned()));
                }
            }

            let header = |key: &str| {
                parts
                    .headers
                    .get(key)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };

            let mut out = Map::new();
            out.insert("status".to_owned(), json!(parts.status.as_u16()));
            out.insert(
                "contentType".to_owned(),
                json!(header("content-type").unwrap_or_else(|| "application/octet-stream".into())),
            );
            if let Some(cd) = header("content-disposition") {
                out.insert("contentDisposition".to_owned(), Value::String(cd));
            }
            if let Some(sha) = header("x-bomcad-sha256") {
                out.insert("sha256".to_owned(), Value::String(sha));
            }
            if let Some(odata) = header("odata-version") {
                out.insert("odataVersion".to_owned(), Value::String(odata));
            }
            out.insert("headers".to_owned(), Value::Object(resp_headers));
            out.insert("encoding".to_owned(), Value::String("base64".to_owned()));
            out.insert("body".to_owned(), Value::String(STANDARD.encode(&bytes)));
            Ok(Value::Object(out))
        })
    }

    fn resolve_root(&self, fields: &Map<String, Value>) -> Result<PathBuf, (&'static str, String)> {
        if let Some(data_dir) = optional_text(fields, "data_dir")? {
            validate_no_nul(data_dir, "data_dir")?;
            let path = PathBuf::from(data_dir);
            return prepare_confined_dir(&path, None);
        }
        if let Some(workspace) = optional_text(fields, "workspace")? {
            validate_no_nul(workspace, "workspace")?;
            let ws = PathBuf::from(workspace);
            if !ws.is_dir() {
                return Err(("not_found", "Choose an existing workspace folder.".to_owned()));
            }
            let canon_ws = ws
                .canonicalize()
                .map_err(|e| ("not_found", format!("workspace unavailable: {e}")))?;
            if canon_ws.join("vault.json").is_file() {
                return Err(("forbidden", "Open this company in Books.".to_owned()));
            }
            let dot_bomcad = canon_ws.join(".bomcad");
            let existed = dot_bomcad.exists();
            let resolved = prepare_confined_dir(&dot_bomcad, Some(&canon_ws))?;
            if !existed {
                let _ = fs::write(resolved.join(".gitignore"), "*\n");
            }
            return Ok(resolved);
        }
        prepare_confined_dir(&self.default_root, None)
    }

    fn open_instance(&self, root: &Path) -> Result<Arc<V2Instance>, (&'static str, String)> {
        check_no_symlink_db_files(root)?;
        let mut guard = self
            .instances
            .lock()
            .map_err(|_| ("internal", "v2 bridge state unavailable".to_owned()))?;
        if let Some(existing) = guard.get(root) {
            return Ok(existing.clone());
        }
        let state = Arc::new(
            V2State::open(root, None, DEFAULT_V2_PORT)
                .map_err(|e| ("internal", format!("opening v2 state: {e:#}")))?,
        );
        let router = v2_nested_router(state.clone());
        let instance = Arc::new(V2Instance { state, router });
        guard.insert(root.to_path_buf(), instance.clone());
        Ok(instance)
    }
}

fn prepare_confined_dir(
    dir: &Path,
    boundary: Option<&Path>,
) -> Result<PathBuf, (&'static str, String)> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err((
                    "forbidden",
                    "Refusing symlinked or non-directory platform state path.".to_owned(),
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)
                .map_err(|err| ("internal", format!("creating platform state directory: {err}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        Err(e) => {
            return Err(("internal", format!("inspecting platform state path: {e}")));
        }
    }

    let canon = dir
        .canonicalize()
        .map_err(|e| ("internal", format!("canonicalizing platform state path: {e}")))?;
    if let Some(parent_boundary) = boundary
        && !canon.starts_with(parent_boundary)
    {
        return Err((
            "forbidden",
            "Platform state directory escapes the workspace boundary.".to_owned(),
        ));
    }
    check_no_symlink_db_files(&canon)?;
    Ok(canon)
}

fn check_no_symlink_db_files(root: &Path) -> Result<(), (&'static str, String)> {
    for name in [
        "auth.sqlite",
        "auth.sqlite-wal",
        "auth.sqlite-shm",
        "auth.sqlite-journal",
        "v2",
    ] {
        if let Ok(meta) = fs::symlink_metadata(root.join(name))
            && meta.file_type().is_symlink()
        {
            return Err((
                "forbidden",
                "Refusing symlinked database entry in platform state directory.".to_owned(),
            ));
        }
    }
    Ok(())
}

fn parse_method(raw: &str) -> Result<Method, (&'static str, String)> {
    let upper = raw.trim().to_ascii_uppercase();
    match upper.as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        "OPTIONS" => Ok(Method::OPTIONS),
        "HEAD" => Ok(Method::HEAD),
        _ => Err((
            "bad_request",
            format!("unsupported HTTP method {raw:?} for v2.request"),
        )),
    }
}

fn parse_nested_v2_uri(raw: &str) -> Result<Uri, (&'static str, String)> {
    if raw.contains('\0') || raw.contains('\r') || raw.contains('\n') {
        return Err(("bad_request", "invalid characters in v2 path".to_owned()));
    }
    let uri: Uri = raw
        .parse()
        .map_err(|_| ("bad_request", "invalid v2 request path".to_owned()))?;
    if uri.scheme().is_some() || uri.authority().is_some() {
        return Err((
            "forbidden",
            "Only relative /api/v2/* paths are allowed.".to_owned(),
        ));
    }
    let path = uri.path();
    let stripped = path.strip_prefix(API_V2_PREFIX).ok_or_else(|| {
        (
            "forbidden",
            "Path must start with /api/v2/.".to_owned(),
        )
    })?;
    if !stripped.is_empty() && !stripped.starts_with('/') {
        return Err((
            "forbidden",
            "Path must start with /api/v2/.".to_owned(),
        ));
    }
    if stripped.split('/').any(|seg| seg == "..") {
        return Err(("forbidden", "Path traversal is not allowed.".to_owned()));
    }
    let nested_path = if stripped.is_empty() { "/" } else { stripped };
    let nested = match uri.query() {
        Some(q) => format!("{nested_path}?{q}"),
        None => nested_path.to_owned(),
    };
    nested
        .parse::<Uri>()
        .map_err(|_| ("bad_request", "invalid nested v2 URI".to_owned()))
}

fn validate_no_nul(path: &str, key: &str) -> Result<(), (&'static str, String)> {
    if path.trim().is_empty() || path.contains('\0') {
        return Err((
            "bad_request",
            format!("{key} must be a non-empty path without NUL bytes"),
        ));
    }
    Ok(())
}

fn required_text<'a>(
    fields: &'a Map<String, Value>,
    key: &str,
    op: &str,
) -> Result<&'a str, (&'static str, String)> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ("bad_request", format!("{op} needs {key}, non-empty text")))
}

fn optional_text<'a>(
    fields: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, (&'static str, String)> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(("bad_request", format!("{key} must be text or null"))),
    }
}

fn allow(op: &str, fields: &Map<String, Value>, keys: &[&str]) -> Result<(), (&'static str, String)> {
    match fields
        .keys()
        .find(|k| *k != "op" && !keys.contains(&k.as_str()))
    {
        Some(key) => {
            let takes = if keys.is_empty() {
                "takes nothing else".to_owned()
            } else {
                format!("takes {}", keys.join(", "))
            };
            Err(("bad_request", format!("{op} has no key {key:?}; it {takes}")))
        }
        None => Ok(()),
    }
}
