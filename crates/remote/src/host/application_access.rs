use super::{AuthedSession, ClientOutbound, RemoteManager, SharedState};
use crate::{ApplicationScope, ApplicationSummary, api::ApiError, application::Grant};
use anyhow::{Result, anyhow, ensure};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{
        HeaderName, HeaderValue, Method, Request, Uri,
        header::{AUTHORIZATION, CONTENT_TYPE},
    },
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bomcad_server::{
    AppState,
    v2::{DEFAULT_V2_PORT, V2State, v2_nested_router},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::mpsc::UnboundedSender;
use tower::ServiceExt;

const API_V2_PREFIX: &str = "/api/v2";
const MAX_V2_REQUEST_BYTES: usize = 3_000_000;
const MAX_V2_BINARY_RESPONSE_BYTES: usize = 3_000_000;
const MAX_V2_JSON_RESPONSE_BYTES: usize = 3_750_000;
const MAX_V2_RPC_RESULT_BYTES: usize = 4 * 1024 * 1024 - 64 * 1024;

const SAFE_V2_REQUEST_HEADERS: &[&str] = &[
    "accept",
    "content-type",
    "idempotency-key",
    "x-idempotency-key",
    "if-match",
    "if-none-match",
    "x-request-id",
];

const SAFE_V2_RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "content-disposition",
    "etag",
    "cache-control",
    "x-request-id",
    "x-bomcad-export-sha256",
    "x-bomcad-sha256",
    "x-bomcad-basis",
    "odata-version",
];

pub(super) struct V2HostInstance {
    state: Arc<V2State>,
    router: Router,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct V2RemoteRequest {
    method: String,
    path: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    tenant: Option<String>,
    #[serde(default)]
    headers: Option<HashMap<String, String>>,
    #[serde(default)]
    body: Option<Value>,
    #[serde(default)]
    body_base64: Option<String>,
    #[serde(default)]
    body_text: Option<String>,
    #[serde(default)]
    multipart: Option<Vec<MultipartPart>>,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MultipartPart {
    name: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    body_base64: Option<String>,
}

impl RemoteManager {
    /// Only the Mac initiates or changes a grant. The connection identifier
    /// binds the confirmation to the live session shown in Remote Access.
    pub fn grant_application(
        &self,
        device_id: &str,
        connection_id: &str,
        project: &str,
        state: AppState,
        scope: ApplicationScope,
    ) -> Result<()> {
        let (root, lifetime) = self
            .open_projects
            .live_project(project)
            .ok_or_else(|| anyhow!("Open this project on the Mac first."))?;
        let grant = Grant::new(
            ApplicationSummary {
                device_id: device_id.into(),
                connection_id: connection_id.into(),
                project: project.into(),
                scope,
            },
            state,
            (&root, lifetime),
        )?;
        self.set_application(device_id, connection_id, project, Some(Arc::new(grant)))
    }

    pub fn revoke_application(
        &self,
        device_id: &str,
        connection_id: &str,
        project: &str,
    ) -> Result<()> {
        self.set_application(device_id, connection_id, project, None)
    }

    fn set_application(
        &self,
        device_id: &str,
        connection_id: &str,
        project: &str,
        grant: Option<Arc<Grant>>,
    ) -> Result<()> {
        let shared = self.require_shared_in(None)?;
        let (label, action) = {
            let mut clients = shared
                .clients
                .lock()
                .map_err(|_| anyhow!("Remote Access is unavailable."))?;
            if grant.is_some() {
                ensure!(
                    !clients.values().any(|slot| {
                        slot.connection_id != connection_id
                            && slot
                                .authed
                                .as_ref()
                                .is_some_and(|session| session.device_id == device_id)
                            && slot.applications.values().any(|g| g.active())
                    }),
                    "This device already has an active connection. Review its permissions first."
                );
            }
            let slot = clients
                .values_mut()
                .find(|slot| {
                    slot.connection_id == connection_id
                        && slot
                            .authed
                            .as_ref()
                            .is_some_and(|session| session.device_id == device_id)
                })
                .ok_or_else(|| {
                    anyhow!("This device disconnected. Review the current connection.")
                })?;
            let label = slot.authed.as_ref().unwrap().label.clone();
            let action = if let Some(grant) = grant {
                ensure!(grant.active(), "The project has closed.");
                slot.applications.insert(project.to_owned(), grant);
                "Shared project access"
            } else {
                slot.applications.remove(project);
                "Removed project access"
            };
            let _ = slot.out_tx.send(ClientOutbound::PushEvent(
                json!({"event":"app.changed", "project":project}),
            ));
            (label, action)
        };
        shared.emit_activity(device_id, &label, "access", action, true);
        shared.emit_changed();
        Ok(())
    }
}

impl SharedState {
    pub(super) fn expire_applications(&self) {
        let mut expired = false;
        {
            let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            for slot in clients.values_mut() {
                slot.applications.retain(|project, grant| {
                    if grant.active() {
                        return true;
                    }
                    expired = true;
                    let _ = slot.out_tx.send(ClientOutbound::PushEvent(
                        json!({"event":"app.changed", "project":project}),
                    ));
                    false
                });
            }
        }
        if expired {
            self.emit_changed();
        }
    }

    fn is_session_active(
        &self,
        cid: u32,
        out: &UnboundedSender<ClientOutbound>,
        session: &AuthedSession,
    ) -> bool {
        let Ok(clients) = self.clients.lock() else {
            return false;
        };
        let Some(slot) = clients.get(&cid) else {
            return false;
        };
        slot.out_tx.same_channel(out)
            && slot
                .authed
                .as_ref()
                .is_some_and(|authed| authed.device_id == session.device_id)
    }

    fn application(
        &self,
        cid: u32,
        out: &UnboundedSender<ClientOutbound>,
        session: &AuthedSession,
        project: &str,
    ) -> Option<Arc<Grant>> {
        let clients = self.clients.lock().ok()?;
        let slot = clients.get(&cid)?;
        if !slot.out_tx.same_channel(out) || slot.authed.as_ref()?.device_id != session.device_id {
            return None;
        }
        slot.applications
            .get(project)
            .filter(|g| g.active())
            .cloned()
    }

    fn resolve_standalone_v2_root(&self) -> PathBuf {
        let data_v2 = self.data_dir.join("v2");
        if is_real_dir(&data_v2) {
            return self.data_dir.clone();
        }
        self.service.cache_dir().join("v2-platform")
    }

    fn existing_v2_root_for_project(&self, project: &str) -> Option<PathBuf> {
        if let Some(project_root) = self.open_projects.root_of(project) {
            let dot_bomcad = project_root.join(".bomcad");
            if is_real_dir(&dot_bomcad)
                && (is_real_dir(&dot_bomcad.join("v2")) || dot_bomcad.join("auth.sqlite").is_file())
            {
                return Some(dot_bomcad);
            }
        }
        let standalone = self.resolve_standalone_v2_root();
        if is_real_dir(&standalone.join("v2")) || standalone.join("auth.sqlite").is_file() {
            return Some(standalone);
        }
        None
    }

    fn resolve_v2_root_for_project(
        &self,
        project: &str,
    ) -> Result<(PathBuf, Option<PathBuf>), ApiError> {
        let project_root = self
            .open_projects
            .root_of(project)
            .ok_or_else(v2_denied)?;
        let dot_bomcad = project_root.join(".bomcad");
        if is_real_dir(&dot_bomcad)
            && (is_real_dir(&dot_bomcad.join("v2")) || dot_bomcad.join("auth.sqlite").is_file())
        {
            return Ok((dot_bomcad, Some(project_root)));
        }
        // Never mutate bare CAD project folders with a new `.bomcad/` directory;
        // fall back to the host's standalone v2 platform store.
        Ok((self.resolve_standalone_v2_root(), Some(project_root)))
    }

    fn open_v2_instance(
        &self,
        root: &Path,
        workspace_root: Option<&Path>,
    ) -> Result<Arc<V2HostInstance>, ApiError> {
        let canon = prepare_confined_v2_dir(root)?;
        let mut guard = self
            .v2_instances
            .lock()
            .map_err(|_| ApiError::new("internal", "Workspace state unavailable."))?;
        if let Some(existing) = guard.get(&canon) {
            return Ok(existing.clone());
        }
        let mut state = V2State::open(&canon, None, DEFAULT_V2_PORT)
            .map_err(|_| ApiError::new("internal", "Could not open workspace state."))?;
        if let Some(ws) = workspace_root {
            state = state.with_workspace_root(ws);
        }
        let state = Arc::new(state);
        let router = v2_nested_router(state.clone());
        let instance = Arc::new(V2HostInstance { state, router });
        guard.insert(canon, instance.clone());
        Ok(instance)
    }

    fn list_v2_tenants_if_present(&self, root: &Path) -> Vec<Value> {
        if !is_real_dir(&root.join("v2")) {
            return Vec::new();
        }
        let Ok(instance) = self.open_v2_instance(root, None) else {
            return Vec::new();
        };
        let Ok(list) = instance.state.tenants.list_tenants() else {
            return Vec::new();
        };
        list.into_iter()
            .map(|t| {
                json!({
                    "slug": t.slug,
                    "name": t.slug,
                    "areas": ["engineering", "operations", "books"],
                })
            })
            .collect()
    }

    pub(super) async fn application_call(
        self: &Arc<Self>,
        cid: u32,
        out: &UnboundedSender<ClientOutbound>,
        session: &AuthedSession,
        method: &str,
        params: Value,
    ) -> Result<Value, ApiError> {
        if method == "api.v2.request" {
            return self.v2_call(cid, out, session, params).await;
        }
        let denied = || {
            ApiError::new(
                "forbidden",
                "Ask the Mac to share this project with this device.",
            )
        };
        if method == "app.access" {
            if !self.is_session_active(cid, out, session) {
                return Err(denied());
            }
            let project_opt = match &params {
                Value::Null => None,
                Value::Object(obj) => {
                    if obj.is_empty() {
                        None
                    } else if obj.len() == 1 && obj.contains_key("project") {
                        match &obj["project"] {
                            Value::Null => None,
                            Value::String(s) if s.is_empty() => None,
                            Value::String(s) => Some(s.clone()),
                            _ => return Err(denied()),
                        }
                    } else {
                        return Err(denied());
                    }
                }
                _ => return Err(denied()),
            };

            let Some(project) = project_opt else {
                let shared = self.clone();
                let tenants = tokio::task::spawn_blocking(move || {
                    let root = shared.resolve_standalone_v2_root();
                    shared.list_v2_tenants_if_present(&root)
                })
                .await
                .map_err(|_| ApiError::new("internal", "Workspace status unavailable."))?;
                if !self.is_session_active(cid, out, session) {
                    return Err(denied());
                }
                let active_tenant = tenants
                    .first()
                    .and_then(|t| t["slug"].as_str())
                    .map(str::to_owned);
                let mut standalone = json!(ApplicationScope::default());
                standalone["available_companies"] = json!([]);
                standalone["v2"] = json!(true);
                standalone["operations"] = json!("tenant");
                standalone["books"] = json!("tenant");
                standalone["tenants"] = json!(tenants);
                if let Some(active) = active_tenant {
                    standalone["active_tenant"] = json!(active);
                }
                return Ok(standalone);
            };

            if !self.open_projects.contains(&project) {
                return Err(denied());
            }
            return Ok(match self.application(cid, out, session, &project) {
                None => {
                    let mut empty = json!(ApplicationScope::default());
                    empty["available_companies"] = json!([]);
                    empty
                }
                Some(grant) => {
                    let mut access = grant.access();
                    if let Some(root) = self.existing_v2_root_for_project(&project) {
                        let shared = self.clone();
                        if let Ok(tenants) = tokio::task::spawn_blocking(move || {
                            shared.list_v2_tenants_if_present(&root)
                        })
                        .await
                        {
                            access["v2"] = json!(true);
                            if !tenants.is_empty() {
                                if let Some(first) = tenants[0]["slug"].as_str() {
                                    access["active_tenant"] = json!(first);
                                }
                                access["tenants"] = json!(tenants);
                            }
                        }
                    }
                    access
                }
            });
        }

        let project = params["project"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or_else(denied)?
            .to_owned();
        let current = || self.application(cid, out, session, &project);
        let grant = current().ok_or_else(denied)?;
        let expected = grant.clone();
        let shared = self.clone();
        let connection = out.clone();
        let client = session.clone();
        let handle = tokio::runtime::Handle::current();
        let action = params["method"].as_str().unwrap_or_default().to_owned();
        let result = tokio::task::spawn_blocking(move || {
            if !shared
                .application(cid, &connection, &client, &grant.summary.project)
                .is_some_and(|g| Arc::ptr_eq(&g, &grant))
            {
                return Err(denied());
            }
            handle.block_on(grant.request(params, &shared.mutations))
        })
        .await
        .map_err(|_| ApiError::new("internal", "Project request failed."))?;
        if !current().is_some_and(|g| Arc::ptr_eq(&g, &expected)) {
            return Err(denied());
        }
        if action == "POST" {
            let ok = result.as_ref().is_ok_and(|v| {
                v["status"]
                    .as_u64()
                    .is_some_and(|s| (200..300).contains(&s))
            });
            self.emit_activity(
                &session.device_id,
                &session.label,
                "request",
                "Project request",
                ok,
            );
        }
        result
    }

    async fn v2_call(
        self: &Arc<Self>,
        cid: u32,
        out: &UnboundedSender<ClientOutbound>,
        session: &AuthedSession,
        params: Value,
    ) -> Result<Value, ApiError> {
        if !self.is_session_active(cid, out, session) {
            return Err(v2_denied());
        }
        let req: V2RemoteRequest = serde_json::from_value(params)
            .map_err(|_| ApiError::new("bad_request", "Invalid request parameters."))?;

        let http_method = parse_v2_method(&req.method)?;
        let (nested_uri, nested_path) = parse_nested_v2_uri(&req.path)?;

        if let Some(tenant) = req.tenant.as_deref().filter(|t| !t.is_empty())
            && !safe_path_id(tenant)
        {
            return Err(ApiError::new("bad_request", "Invalid workspace identifier."));
        }
        if let Some(id) = req.request_id.as_deref()
            && !valid_request_id(id)
        {
            return Err(ApiError::new("bad_request", "Invalid request identifier."));
        }

        let project_grant = if let Some(project) = req.project.as_deref().filter(|p| !p.is_empty())
        {
            let grant = self
                .application(cid, out, session, project)
                .ok_or_else(v2_denied)?;
            if is_auditor_only(&grant.summary.scope)
                && !is_readonly_v2_request(&http_method, &nested_path)
            {
                return Err(v2_denied());
            }
            Some(grant)
        } else {
            None
        };

        let (v2_root, workspace_root) = if let Some(ref grant) = project_grant {
            self.resolve_v2_root_for_project(&grant.summary.project)?
        } else {
            (self.resolve_standalone_v2_root(), None)
        };

        let (body_bytes, inferred_content_type) = encode_v2_request_body(
            &http_method,
            req.body,
            req.body_base64,
            req.body_text,
            req.multipart,
            req.content_type,
        )?;

        let mut safe_headers = Vec::new();
        let mut has_content_type = false;
        let mut has_request_id = false;
        let mut has_idempotency = false;

        if let Some(headers) = req.headers {
            for (name, value) in headers {
                let lower = name.trim().to_ascii_lowercase();
                if lower.starts_with("x-bomcad-") || !SAFE_V2_REQUEST_HEADERS.contains(&lower.as_str())
                {
                    continue;
                }
                if value.bytes().any(|b| b <= 0x1f || b == 0x7f) {
                    return Err(ApiError::new("bad_request", "Invalid request header."));
                }
                let header_name = HeaderName::from_bytes(lower.as_bytes())
                    .map_err(|_| ApiError::new("bad_request", "Invalid request header."))?;
                let header_value = HeaderValue::from_str(value.trim())
                    .map_err(|_| ApiError::new("bad_request", "Invalid request header."))?;
                if lower == "content-type" {
                    has_content_type = true;
                } else if lower == "x-request-id" {
                    has_request_id = true;
                } else if lower == "idempotency-key" || lower == "x-idempotency-key" {
                    has_idempotency = true;
                }
                safe_headers.push((header_name, header_value));
            }
        }

        if let Some(req_id) = req.request_id.as_deref() {
            if !has_request_id
                && let Ok(val) = HeaderValue::from_str(req_id)
            {
                safe_headers.push((HeaderName::from_static("x-request-id"), val));
            }
            if !has_idempotency
                && is_write_method(&http_method)
                && let Ok(val) = HeaderValue::from_str(req_id)
            {
                safe_headers.push((HeaderName::from_static("idempotency-key"), val));
            }
        }

        // Multipart always supplies its own boundary content-type.
        if let Some(ct) = inferred_content_type {
            if ct.starts_with("multipart/form-data;") {
                safe_headers.retain(|(k, _)| k != &CONTENT_TYPE);
                has_content_type = false;
            }
            if !has_content_type
                && let Ok(val) = HeaderValue::from_str(&ct)
            {
                safe_headers.push((CONTENT_TYPE, val));
            }
        }

        let is_write = is_write_method(&http_method);
        let expected_grant = project_grant.clone();
        let shared = self.clone();
        let connection = out.clone();
        let client = session.clone();
        let handle = tokio::runtime::Handle::current();

        let result = tokio::task::spawn_blocking(move || {
            if let Some(ref grant) = project_grant {
                if !shared
                    .application(cid, &connection, &client, &grant.summary.project)
                    .is_some_and(|g| Arc::ptr_eq(&g, grant))
                {
                    return Err(v2_denied());
                }
            } else if !shared.is_session_active(cid, &connection, &client) {
                return Err(v2_denied());
            }

            let instance = shared.open_v2_instance(&v2_root, workspace_root.as_deref())?;
            let mut builder = Request::builder().method(http_method.clone()).uri(nested_uri);
            for (name, value) in safe_headers {
                builder = builder.header(name, value);
            }
            if let Some(token) = instance.state.loopback_token() {
                let bearer = format!("Bearer {token}");
                let value = HeaderValue::from_str(&bearer)
                    .map_err(|_| ApiError::new("internal", "Could not authorize local request."))?;
                builder = builder.header(AUTHORIZATION, value);
            }

            let request = builder
                .body(if body_bytes.is_empty() {
                    Body::empty()
                } else {
                    Body::from(body_bytes)
                })
                .map_err(|_| ApiError::new("bad_request", "Invalid workspace request."))?;

            let scrub_root = v2_root.to_string_lossy().into_owned();
            let scrub_ws = workspace_root
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned());

            handle.block_on(async move {
                let response = instance
                    .router
                    .clone()
                    .oneshot(request)
                    .await
                    .map_err(|_| ApiError::new("internal", "Workspace request failed."))?;
                format_v2_response(
                    &http_method,
                    response,
                    &scrub_root,
                    scrub_ws.as_deref(),
                )
                .await
            })
        })
        .await
        .map_err(|_| ApiError::new("internal", "Workspace request failed."))?;

        // Fail closed if access or pairing was revoked while the request was running.
        if let Some(ref expected) = expected_grant {
            if !self
                .application(cid, out, session, &expected.summary.project)
                .is_some_and(|g| Arc::ptr_eq(&g, expected))
            {
                return Err(v2_denied());
            }
        } else if !self.is_session_active(cid, out, session) {
            return Err(v2_denied());
        }

        if is_write {
            let ok = result.as_ref().is_ok_and(|v| {
                v["status"]
                    .as_u64()
                    .is_some_and(|s| (200..300).contains(&s))
            });
            self.emit_activity(
                &session.device_id,
                &session.label,
                "request",
                "Workspace update",
                ok,
            );
        }
        result
    }
}

fn v2_denied() -> ApiError {
    ApiError::new(
        "forbidden",
        "This action is not available for this device.",
    )
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

fn safe_path_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && !id.contains("..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

fn valid_request_id(id: &str) -> bool {
    (8..=128).contains(&id.len()) && safe_path_id(id)
}

fn is_write_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn is_auditor_only(scope: &ApplicationScope) -> bool {
    let ops_ro = scope.operations.as_deref().is_none_or(|r| r == "auditor");
    let books_ro = scope.books.as_deref().is_none_or(|r| r == "auditor");
    ops_ro && books_ro
}

fn is_readonly_v2_request(method: &Method, nested_path: &str) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    if *method == Method::POST {
        if nested_path.ends_with("/mrp/what-if")
            || nested_path.ends_with("/sales/quote-matrix")
            || nested_path.ends_with("/finance/consolidation")
        {
            return true;
        }
        if let Some((_, op)) = nested_path.rsplit_once("/books/op/") {
            return matches!(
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
                    | "books.statements.list"
                    | "books.reconcile.status"
                    | "books.receipts.list"
                    | "books.tax.quote"
                    | "books.reports.statements"
                    | "books.quote.list"
            );
        }
    }
    false
}

fn parse_v2_method(raw: &str) -> Result<Method, ApiError> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "HEAD" => Ok(Method::HEAD),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        "OPTIONS" => Ok(Method::OPTIONS),
        _ => Err(ApiError::new("bad_request", "Unsupported HTTP method.")),
    }
}

fn percent_decode_path(raw: &str) -> Result<String, ApiError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ApiError::new("bad_request", "Invalid request path."));
            }
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| ApiError::new("bad_request", "Invalid request path."))?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| ApiError::new("bad_request", "Invalid request path."))?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ApiError::new("bad_request", "Invalid request path."))
}

fn parse_nested_v2_uri(raw: &str) -> Result<(Uri, String), ApiError> {
    if raw.len() > 4096
        || raw.contains('\0')
        || raw.contains('\r')
        || raw.contains('\n')
        || raw.contains('#')
        || raw.contains('\\')
    {
        return Err(ApiError::new("bad_request", "Invalid request path."));
    }
    let uri: Uri = raw
        .parse()
        .map_err(|_| ApiError::new("bad_request", "Invalid request path."))?;
    if uri.scheme().is_some() || uri.authority().is_some() {
        return Err(ApiError::new(
            "forbidden",
            "Only workspace API paths are allowed.",
        ));
    }
    let path = uri.path();
    let stripped = path.strip_prefix(API_V2_PREFIX).ok_or_else(|| {
        ApiError::new("forbidden", "Only workspace API paths are allowed.")
    })?;
    if !stripped.is_empty() && !stripped.starts_with('/') {
        return Err(ApiError::new(
            "forbidden",
            "Only workspace API paths are allowed.",
        ));
    }
    let decoded = percent_decode_path(stripped)?;
    if decoded.contains('\0')
        || decoded.contains('\\')
        || stripped.split('/').any(|seg| seg == "..")
        || decoded.split('/').any(|seg| seg == "..")
    {
        return Err(ApiError::new("forbidden", "Path traversal is not allowed."));
    }
    let nested_path = if stripped.is_empty() { "/" } else { stripped };
    if nested_path == "/stream" || nested_path.ends_with("/stream") {
        return Err(ApiError::new(
            "bad_request",
            "Live event streams are not supported over single-request remote calls.",
        ));
    }
    if nested_path == "/auth/tokens"
        || nested_path.starts_with("/auth/tokens/")
        || nested_path == "/auth/loopback-exchange"
        || nested_path == "/auth/register"
    {
        return Err(ApiError::new(
            "forbidden",
            "This security action is only available on the host.",
        ));
    }
    let nested = match uri.query() {
        Some(q) => format!("{nested_path}?{q}"),
        None => nested_path.to_owned(),
    };
    let parsed_nested = nested
        .parse::<Uri>()
        .map_err(|_| ApiError::new("bad_request", "Invalid request path."))?;
    Ok((parsed_nested, nested_path.to_owned()))
}

fn encode_v2_request_body(
    method: &Method,
    body: Option<Value>,
    body_base64: Option<String>,
    body_text: Option<String>,
    multipart: Option<Vec<MultipartPart>>,
    content_type: Option<String>,
) -> Result<(Vec<u8>, Option<String>), ApiError> {
    let provided = usize::from(body.is_some())
        + usize::from(body_base64.is_some())
        + usize::from(body_text.is_some())
        + usize::from(multipart.is_some());
    if provided > 1 {
        return Err(ApiError::new(
            "bad_request",
            "Provide only one request body format.",
        ));
    }
    if matches!(*method, Method::GET | Method::HEAD) {
        if provided > 0 {
            return Err(ApiError::new(
                "bad_request",
                "Read requests cannot include a body.",
            ));
        }
        return Ok((Vec::new(), None));
    }

    let clean_ct = content_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.bytes().any(|b| b <= 0x1f || b == 0x7f))
        .map(str::to_owned);

    let (bytes, ct) = if let Some(b64) = body_base64 {
        let decoded = STANDARD
            .decode(b64.trim())
            .map_err(|_| ApiError::new("bad_request", "Invalid binary request payload."))?;
        (
            decoded,
            Some(clean_ct.unwrap_or_else(|| "application/octet-stream".to_owned())),
        )
    } else if let Some(parts) = multipart {
        let (bytes, boundary) = build_multipart_body(parts)?;
        (bytes, Some(format!("multipart/form-data; boundary={boundary}")))
    } else if let Some(text) = body_text {
        (
            text.into_bytes(),
            Some(clean_ct.unwrap_or_else(|| "text/plain; charset=utf-8".to_owned())),
        )
    } else if let Some(json_val) = body {
        let bytes = serde_json::to_vec(&json_val)
            .map_err(|_| ApiError::new("bad_request", "Invalid JSON request body."))?;
        (
            bytes,
            Some(clean_ct.unwrap_or_else(|| "application/json".to_owned())),
        )
    } else {
        (Vec::new(), clean_ct)
    };

    if bytes.len() > MAX_V2_REQUEST_BYTES {
        return Err(ApiError::new(
            "too_large",
            "This upload is too large for paired remote access. Try again on the host.",
        ));
    }
    Ok((bytes, ct))
}

fn sanitize_disposition_token(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0' | '"' | '\\' | '/'))
        .collect();
    if cleaned.trim().is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

fn build_multipart_body(parts: Vec<MultipartPart>) -> Result<(Vec<u8>, String), ApiError> {
    let nonce = crate::crypto::random_bytes::<8>()
        .map_err(|_| ApiError::new("internal", "Could not prepare upload."))?;
    let boundary = format!("bomcad-e2ee-{}", crate::crypto::hex_encode(&nonce));
    let mut out = Vec::new();
    for part in parts {
        let name = sanitize_disposition_token(&part.name, "field");
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        if let Some(b64) = part.body_base64 {
            let file_bytes = STANDARD
                .decode(b64.trim())
                .map_err(|_| ApiError::new("bad_request", "Invalid multipart file payload."))?;
            let filename = sanitize_disposition_token(
                part.filename.as_deref().unwrap_or("upload.bin"),
                "upload.bin",
            );
            let ct = part
                .content_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.bytes().any(|b| b <= 0x1f || b == 0x7f))
                .unwrap_or("application/octet-stream");
            out.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\
                     Content-Type: {ct}\r\n\r\n"
                )
                .as_bytes(),
            );
            out.extend_from_slice(&file_bytes);
            out.extend_from_slice(b"\r\n");
        } else {
            let value = part.value.unwrap_or_default();
            out.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            );
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        if out.len() > MAX_V2_REQUEST_BYTES {
            return Err(ApiError::new(
                "too_large",
                "This upload is too large for paired remote access. Try again on the host.",
            ));
        }
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((out, boundary))
}

fn is_binary_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        "application/pdf"
            | "application/zip"
            | "application/x-zip-compressed"
            | "application/gzip"
            | "application/x-gzip"
            | "application/octet-stream"
            | "application/vnd.sqlite3"
            | "application/x-sqlite3"
            | "model/gltf-binary"
            | "model/stl"
    ) || media_type.starts_with("image/")
        || media_type.starts_with("model/")
        || media_type.starts_with("audio/")
        || media_type.starts_with("video/")
        || media_type.starts_with("font/")
}

async fn format_v2_response(
    method: &Method,
    response: axum::response::Response,
    scrub_root: &str,
    scrub_ws: Option<&str>,
) -> Result<Value, ApiError> {
    let (parts, resp_body) = response.into_parts();
    let status = parts.status.as_u16();

    let mut safe_headers = Map::new();
    for (name, value) in &parts.headers {
        let lower = name.as_str().to_ascii_lowercase();
        if SAFE_V2_RESPONSE_HEADERS.contains(&lower.as_str())
            && let Ok(text) = value.to_str()
        {
            safe_headers.insert(lower, Value::String(text.to_owned()));
        }
    }

    let content_type = safe_headers
        .get("content-type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    let is_null_body = matches!(status, 204 | 205 | 304) || *method == Method::HEAD;
    let is_binary = is_binary_media_type(&media_type);
    let max_body = if is_binary {
        MAX_V2_BINARY_RESPONSE_BYTES
    } else {
        MAX_V2_JSON_RESPONSE_BYTES
    };

    let bytes = if is_null_body {
        Vec::new()
    } else {
        to_bytes(resp_body, max_body)
            .await
            .map_err(|_| ApiError::new("too_large", "Open this item on the Mac."))?
            .to_vec()
    };

    let mut out = Map::new();
    out.insert("status".to_owned(), json!(status));
    if !content_type.is_empty() {
        out.insert("content_type".to_owned(), Value::String(content_type));
    }
    if let Some(cd) = safe_headers.get("content-disposition").cloned() {
        out.insert("content_disposition".to_owned(), cd);
    }
    if let Some(etag) = safe_headers.get("etag").cloned() {
        out.insert("etag".to_owned(), etag);
    }
    out.insert("headers".to_owned(), Value::Object(safe_headers));

    if !is_null_body {
        let is_json = media_type == "application/json" || media_type.ends_with("+json");
        if is_json && let Ok(mut parsed) = serde_json::from_slice::<Value>(&bytes) {
            scrub_v2_payload(&mut parsed, scrub_root, scrub_ws);
            out.insert("body".to_owned(), parsed);
        } else if is_binary {
            out.insert(
                "body_base64".to_owned(),
                Value::String(STANDARD.encode(&bytes)),
            );
        } else if let Ok(text) = String::from_utf8(bytes.clone()) {
            out.insert("body_text".to_owned(), Value::String(text));
        } else {
            out.insert(
                "body_base64".to_owned(),
                Value::String(STANDARD.encode(&bytes)),
            );
        }
    }

    let result = Value::Object(out);
    let wire_size = serde_json::to_vec(&result)
        .map(|encoded| encoded.len())
        .unwrap_or(usize::MAX);
    if wire_size > MAX_V2_RPC_RESULT_BYTES {
        return Err(ApiError::new("too_large", "Open this item on the Mac."));
    }
    Ok(result)
}

fn scrub_v2_payload(value: &mut Value, root: &str, workspace: Option<&str>) {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| {
                !key.ends_with("_path")
                    && !key.ends_with("_dir")
                    && !matches!(key.as_str(), "db_path" | "root" | "linked_cad_project")
            });
            for v in map.values_mut() {
                scrub_v2_payload(v, root, workspace);
            }
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|v| scrub_v2_payload(v, root, workspace)),
        Value::String(s)
            if (!root.is_empty() && s.contains(root))
                || workspace.is_some_and(|ws| !ws.is_empty() && s.contains(ws))
                || s.contains("/Users/")
                || s.contains("/private/")
                || s.contains("/home/") =>
        {
            *s = "Available on the Mac.".to_owned();
        }
        _ => {}
    }
}

fn prepare_confined_v2_dir(dir: &Path) -> Result<PathBuf, ApiError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ApiError::new(
                    "forbidden",
                    "Workspace state path is unavailable.",
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)
                .map_err(|_| ApiError::new("internal", "Could not initialize workspace state."))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        Err(_) => {
            return Err(ApiError::new("internal", "Workspace state path unavailable."));
        }
    }

    let canon = dir
        .canonicalize()
        .map_err(|_| ApiError::new("internal", "Workspace state path unavailable."))?;
    for name in [
        "auth.sqlite",
        "auth.sqlite-wal",
        "auth.sqlite-shm",
        "auth.sqlite-journal",
        "v2",
    ] {
        if let Ok(meta) = fs::symlink_metadata(canon.join(name))
            && meta.file_type().is_symlink()
        {
            return Err(ApiError::new(
                "forbidden",
                "Workspace state path is unavailable.",
            ));
        }
    }
    Ok(canon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_uri_parser_confines_paths_and_blocks_traversal_and_streams() {
        let (uri, path) =
            parse_nested_v2_uri("/api/v2/tenants/acme/finance/trial-balance?basis=accrual")
                .unwrap();
        assert_eq!(path, "/tenants/acme/finance/trial-balance");
        assert_eq!(
            uri.to_string(),
            "/tenants/acme/finance/trial-balance?basis=accrual"
        );

        let (root_uri, root_path) = parse_nested_v2_uri("/api/v2").unwrap();
        assert_eq!(root_path, "/");
        assert_eq!(root_uri.to_string(), "/");

        for bad in [
            "/api/overview",
            "/api/v2evil/health",
            "https://evil.test/api/v2/health",
            "/api/v2/tenants/../auth/me",
            "/api/v2/tenants/%2e%2e/auth/me",
            "/api/v2/tenants/acme\\secret",
            "/api/v2/tenants/acme/stream",
            "/api/v2/auth/tokens",
            "/api/v2/auth/tokens/tok_1",
            "/api/v2/auth/loopback-exchange",
            "/api/v2/auth/register",
        ] {
            assert!(
                parse_nested_v2_uri(bad).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn multipart_builder_encodes_fields_and_binary_attachments_safely() {
        let (body, boundary) = build_multipart_body(vec![
            MultipartPart {
                name: "vendor\r\nX-Evil: 1".into(),
                value: Some("McMaster-Carr".into()),
                filename: None,
                content_type: None,
                body_base64: None,
            },
            MultipartPart {
                name: "receipt".into(),
                value: None,
                filename: Some("../scan\"1.jpg".into()),
                content_type: Some("image/jpeg".into()),
                body_base64: Some(STANDARD.encode(b"\xff\xd8\xff\xe0")),
            },
        ])
        .unwrap();
        assert!(boundary.starts_with("bomcad-e2ee-"));
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"vendorX-Evil: 1\""));
        assert!(text.contains("McMaster-Carr"));
        assert!(text.contains("filename=\"..scan1.jpg\""));
        assert!(text.contains("Content-Type: image/jpeg"));
    }

    #[test]
    fn v2_payload_scrubber_redacts_host_paths() {
        let mut payload = json!({
            "ok": true,
            "data": {
                "slug": "acme",
                "db_path": "/Users/alice/secret/workspace.sqlite",
                "vault_dir": "/private/tmp/vault",
                "note": "stored in /Users/alice/projects/shop"
            }
        });
        scrub_v2_payload(&mut payload, "/Users/alice/projects", None);
        assert!(payload["data"].get("db_path").is_none());
        assert!(payload["data"].get("vault_dir").is_none());
        assert_eq!(payload["data"]["slug"], "acme");
        assert_eq!(payload["data"]["note"], "Available on the Mac.");
    }

    #[tokio::test]
    async fn v2_host_router_dispatches_tenants_and_json_responses_in_process() {
        let nonce = crate::crypto::hex_encode(&crate::crypto::random_bytes::<8>().unwrap());
        let root = std::env::temp_dir().join(format!("bomcad-remote-v2-unit-{nonce}"));
        let _ = fs::remove_dir_all(&root);
        let canon = prepare_confined_v2_dir(&root).unwrap();
        let state = Arc::new(V2State::open(&canon, None, DEFAULT_V2_PORT).unwrap());
        let router = v2_nested_router(state.clone());
        let token = state.loopback_token().unwrap().to_owned();

        // Create a tenant using the local owner principal.
        let create_req = Request::builder()
            .method(Method::POST)
            .uri("/tenants")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "slug": "acme-remote",
                    "legal_name": "Acme Remote LLC",
                    "company_code": "US01",
                    "currency": "USD"
                })
                .to_string(),
            ))
            .unwrap();
        let create_res = router.clone().oneshot(create_req).await.unwrap();
        let formatted_create =
            format_v2_response(&Method::POST, create_res, &canon.to_string_lossy(), None)
                .await
                .unwrap();
        assert_eq!(formatted_create["status"], 201, "{formatted_create}");
        assert_eq!(formatted_create["body"]["ok"], true);

        // List tenants and verify clean JSON envelope without host path leaks.
        let list_req = Request::builder()
            .method(Method::GET)
            .uri("/tenants")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let list_res = router.clone().oneshot(list_req).await.unwrap();
        let formatted_list =
            format_v2_response(&Method::GET, list_res, &canon.to_string_lossy(), None)
                .await
                .unwrap();
        assert_eq!(formatted_list["status"], 200, "{formatted_list}");
        let tenants = formatted_list["body"]["data"]["tenants"]
            .as_array()
            .unwrap();
        assert_eq!(tenants.len(), 1);
        assert_eq!(tenants[0]["slug"], "acme-remote");
        assert!(!formatted_list.to_string().contains(&canon.to_string_lossy().to_string()));

        let _ = fs::remove_dir_all(&root);
    }
}
