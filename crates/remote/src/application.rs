//! Desktop-authorized application requests over an already authenticated session.
//! No listener, client-supplied identity, or persistent application credential.
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::Path,
    sync::{Mutex, Weak},
};

use anyhow::{Result, ensure};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Uri},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bomcad_books::{CompanyVaultMeta, VAULT_FORMAT_VERSION};
use bomcad_server::{AppState, WorkspaceMode, build_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{api::ApiError, crypto::sha256};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApplicationScope {
    pub operations: Option<String>,
    pub books: Option<String>,
    pub vault: Option<String>,
    pub companies: Vec<String>,
    pub plants: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApplicationSummary {
    pub device_id: String,
    pub connection_id: String,
    pub project: String,
    pub scope: ApplicationScope,
}

/// Single-frame `FRAME_JSON` replies must fit under the 4 MiB `MAX_WS_MESSAGE`
/// limit (relay header + AES-GCM tag + RPC envelope + base64 expansion for
/// binary payloads). Larger CAD meshes and PDFs stream via chunked `asset.get`.
const MAX_BINARY_RESPONSE_BYTES: usize = 3_000_000;
const MAX_JSON_RESPONSE_BYTES: usize = 3_750_000;
const MAX_RPC_RESULT_BYTES: usize = 4 * 1024 * 1024 - 64 * 1024;
const MAX_REPLY_CACHE_ENTRIES: usize = 256;
const MAX_REPLY_CACHE_BYTES: usize = 8 * 1024 * 1024;
const MAX_MUTATION_DIGESTS: usize = 32_768;

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && !id.contains("..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-. ".contains(&c))
        && id.trim() == id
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

fn vault_meta(root: &Path, slug: &str) -> Option<CompanyVaultMeta> {
    if !safe_path_id(slug) || slug.starts_with('.') {
        return None;
    }
    let dir = root.join(".bomcad/books-vaults").join(slug);
    if dir.canonicalize().ok()? != dir || dir.parent()?.join(".gitignore").is_symlink() {
        return None;
    }
    for name in [
        "vault.json",
        "server.sqlite",
        "server.sqlite-wal",
        "server.sqlite-shm",
        "server.sqlite-journal",
        "attachments",
    ] {
        if dir.join(name).is_symlink() {
            return None;
        }
    }
    let file = dir.join("vault.json");
    if !file.is_file()
        || file.metadata().ok()?.len() > 128 * 1024
        || !dir.join("server.sqlite").is_file()
    {
        return None;
    }
    let meta: CompanyVaultMeta = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    (meta.vault_version == VAULT_FORMAT_VERSION && meta.is_private && !meta.vault_id.is_empty())
        .then_some(meta)
}

/// Mac-only choices. Inspect existing vault metadata without opening another company's ledger.
pub fn application_choices(state: &AppState) -> Value {
    let root = &state.inner.workspace;
    let mut vaults = Vec::new();
    let vault_root = root.join(".bomcad/books-vaults");
    if vault_root.canonicalize().ok().as_ref() == Some(&vault_root)
        && let Ok(entries) = fs::read_dir(vault_root)
    {
        for entry in entries.flatten() {
            let Ok(slug) = entry.file_name().into_string() else {
                continue;
            };
            if let Some(meta) = vault_meta(root, &slug) {
                vaults.push(json!({
                    "slug":slug, "company_name":meta.legal_name,
                    "company_code":meta.company_code, "currency":meta.currency,
                }));
            }
        }
    }
    vaults.sort_by_cached_key(|v| v["slug"].as_str().unwrap_or_default().to_owned());
    let snapshot = &state.inner.snapshot;
    let companies = snapshot
        .known_companies(&*state.store())
        .iter()
        .map(|code| {
            let name = snapshot
                .companies
                .iter()
                .find(|c| c.code == *code)
                .map(|c| c.legal_name.clone())
                .unwrap_or_else(|| code.to_string());
            json!({"code":code, "name":name})
        })
        .collect::<Vec<_>>();
    let plants = snapshot
        .plants
        .iter()
        .map(|p| json!({"id":p.id, "name":p.name, "company":p.company}))
        .collect::<Vec<_>>();
    json!({"vaults":vaults, "companies":companies, "plants":plants})
}

fn denied() -> ApiError {
    ApiError::new(
        "forbidden",
        "This action is not shared for this project and device.",
    )
}

fn bad_request() -> ApiError {
    ApiError::new("bad_request", "Invalid application request.")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppRequest {
    project: String,
    method: String,
    path: String,
    body: Option<Value>,
    request_id: Option<String>,
}

type Digest = [u8; 32];
type Response = Result<Value, ApiError>;

#[derive(Default)]
struct MutationLog {
    entries: HashMap<Digest, Digest>,
    order: VecDeque<Digest>,
}

/// Compact digests survive disconnects so reauthorization cannot replay an
/// old edit. Only the live grant retains cached response bodies.
#[derive(Default)]
pub(crate) struct Mutations(Mutex<MutationLog>);

impl Mutations {
    fn reserve(&self, key: Digest, fingerprint: Digest) -> Result<(), ApiError> {
        let mut log = self.0.lock().map_err(|_| denied())?;
        if let Some(&existing) = log.entries.get(&key) {
            if existing != fingerprint {
                return Err(ApiError::new(
                    "conflict",
                    "That request_id belongs to another edit.",
                ));
            }
            return Err(ApiError::new(
                "duplicate_request",
                "This edit may already have been recorded. Refresh before making another edit.",
            ));
        }
        while log.entries.len() >= MAX_MUTATION_DIGESTS {
            let Some(oldest) = log.order.pop_front() else {
                break;
            };
            log.entries.remove(&oldest);
        }
        log.entries.insert(key, fingerprint);
        log.order.push_back(key);
        Ok(())
    }

    fn release(&self, key: &Digest) {
        if let Ok(mut log) = self.0.lock()
            && log.entries.remove(key).is_some()
            && let Some(pos) = log.order.iter().position(|k| k == key)
        {
            log.order.remove(pos);
        }
    }
}

struct CachedReply {
    fingerprint: Digest,
    result: Value,
    size_bytes: usize,
}

#[derive(Default)]
struct ReplyCache {
    entries: HashMap<Digest, CachedReply>,
    order: VecDeque<Digest>,
    total_bytes: usize,
}

impl ReplyCache {
    fn get(&mut self, key: &Digest) -> Option<(Digest, Value)> {
        let entry = self.entries.get(key)?;
        let out = (entry.fingerprint, entry.result.clone());
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(*key);
        }
        Some(out)
    }

    fn insert(&mut self, key: Digest, fingerprint: Digest, result: Value, size_bytes: usize) {
        if size_bytes > MAX_REPLY_CACHE_BYTES {
            return;
        }
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.size_bytes);
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        while self.entries.len() >= MAX_REPLY_CACHE_ENTRIES
            || self.total_bytes.saturating_add(size_bytes) > MAX_REPLY_CACHE_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.size_bytes);
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(size_bytes);
        self.order.push_back(key);
        self.entries.insert(
            key,
            CachedReply {
                fingerprint,
                result,
                size_bytes,
            },
        );
    }
}

pub(crate) struct Grant {
    pub summary: ApplicationSummary,
    available_companies: Vec<String>,
    open: Weak<()>,
    state: AppState,
    vault: Option<CompanyVaultMeta>,
    router: Router,
    replies: Mutex<ReplyCache>,
}

impl Grant {
    pub fn new(
        summary: ApplicationSummary,
        state: AppState,
        project: (&Path, Weak<()>),
    ) -> Result<Self> {
        let scope = &summary.scope;
        let (root, open) = project;
        ensure!(
            state.inner.workspace == root
                && root.canonicalize()? == root
                && !root.join("vault.json").exists(),
            "Choose the open project workspace."
        );
        ensure!(
            scope.operations.is_some() || scope.books.is_some(),
            "Select the access to share."
        );
        ensure!(
            matches!(
                scope.operations.as_deref(),
                None | Some(
                    "auditor"
                        | "buyer"
                        | "warehouse"
                        | "shop_floor"
                        | "planner"
                        | "sales"
                        | "quality"
                        | "engineer"
                        | "accountant"
                )
            ),
            "Select a non-administrator role."
        );
        ensure!(
            matches!(
                scope.books.as_deref(),
                None | Some("auditor" | "accountant")
            ) && scope.books.is_some() == scope.vault.is_some(),
            "Choose one company for Books."
        );
        let snapshot = &state.inner.snapshot;
        let known = snapshot.known_companies(&*state.store());
        ensure!(
            scope
                .companies
                .iter()
                .all(|code| safe_id(code) && known.iter().any(|c| c.to_string() == *code)),
            "Choose companies in this workspace."
        );
        ensure!(
            scope.plants.iter().all(|id| safe_id(id)
                && snapshot.plants.iter().any(|p| p.id.to_string() == *id
                    && (scope.companies.is_empty()
                        || scope.companies.contains(&p.company.to_string())))),
            "Choose plants within the selected companies."
        );
        let vault = if let Some(slug) = &scope.vault {
            let meta = vault_meta(root, slug)
                .ok_or_else(|| anyhow::anyhow!("Select an existing company in this project."))?;
            ensure!(
                scope.plants.is_empty()
                    && (scope.companies.is_empty()
                        || scope.companies.contains(&meta.company_code.to_string())),
                "Books requires the selected company's full scope."
            );
            Some(meta)
        } else {
            None
        };
        let available_companies = known
            .iter()
            .filter(|code| {
                scope.operations.is_some()
                    && (scope.companies.is_empty() || scope.companies.contains(&code.to_string()))
                    && (scope.plants.is_empty()
                        || snapshot.plants.iter().any(|p| {
                            p.company == **code && scope.plants.contains(&p.id.to_string())
                        }))
            })
            .map(ToString::to_string)
            .collect();
        let router = build_router(state.clone());
        Ok(Self {
            summary,
            available_companies,
            open,
            state,
            vault,
            router,
            replies: Mutex::default(),
        })
    }

    pub fn active(&self) -> bool {
        self.open.strong_count() > 0
    }

    fn has_all_companies(&self) -> bool {
        let scope = &self.summary.scope;
        if scope.companies.is_empty() {
            return true;
        }
        let known = self
            .state
            .inner
            .snapshot
            .known_companies(&*self.state.store());
        !known.is_empty()
            && known
                .iter()
                .all(|company| scope.companies.contains(&company.to_string()))
    }

    fn allows_revisions(&self) -> bool {
        let scope = &self.summary.scope;
        scope.operations.as_deref() == Some("engineer")
            && scope.plants.is_empty()
            && self.has_all_companies()
    }

    pub fn access(&self) -> Value {
        let mut access = json!(self.summary.scope);
        access["available_companies"] = json!(self.available_companies);
        access["revisions"] = json!(self.allows_revisions());
        access
    }

    pub async fn request(&self, params: Value, mutations: &Mutations) -> Response {
        let req: AppRequest = serde_json::from_value(params).map_err(|_| bad_request())?;
        let scope = &self.summary.scope;
        let root = &self.state.inner.workspace;
        if !self.active()
            || req.project != self.summary.project
            || root.canonicalize().ok().as_ref() != Some(root)
        {
            return Err(denied());
        }
        let mut uri: Uri = req.path.parse().map_err(|_| bad_request())?;
        if uri.scheme().is_some()
            || uri.authority().is_some()
            || !uri.path().starts_with("/api/")
            || req.path.len() > 4096
            || req.path.contains('#')
            || uri.path().contains(['%', '\\'])
            || uri.path().contains("..")
            || !valid_query(&uri)
        {
            return Err(denied());
        }
        let mut body = req.body.unwrap_or_else(|| json!({}));
        if !body.is_object() || forbidden_fields_for(&req.method, uri.path(), &body) {
            return Err(denied());
        }
        if req.method == "GET" && body != json!({}) {
            return Err(bad_request());
        }
        if let Some(id) = req.request_id.as_deref()
            && !valid_request_id(id)
        {
            return Err(ApiError::new(
                "bad_request",
                "Invalid request_id.",
            ));
        }
        let list = uri.path() == "/api/books/vaults" && req.method == "GET";
        let mut method = req.method.as_str();
        let (role, edit) = if uri.path().starts_with("/api/books/") {
            let slug = scope.vault.as_deref().ok_or_else(denied)?;
            let role = scope.books.as_deref().ok_or_else(denied)?;
            if vault_meta(root, slug).as_ref() != self.vault.as_ref()
                || body.get("vault").is_some_and(|v| v != slug)
            {
                return Err(denied());
            }
            if method == "GET"
                && uri
                    .path()
                    .strip_prefix("/api/books/invoice/")
                    .and_then(|tail| tail.strip_suffix("/pdf"))
                    .is_some_and(safe_path_id)
            {
                let expected = format!("vault={slug}");
                if uri.query().is_some_and(|q| q != expected) {
                    return Err(denied());
                }
                uri = format!("{}?{expected}", uri.path())
                    .parse()
                    .map_err(|_| denied())?;
                (role, false)
            } else {
                if uri.query().is_some() {
                    return Err(denied());
                }
                if list {
                    uri = Uri::from_static("/api/books/op/books.vault.summary");
                    method = "POST";
                }
                if method != "POST" {
                    return Err(denied());
                }
                body["vault"] = json!(slug);
                let op = uri
                    .path()
                    .strip_prefix("/api/books/op/books.")
                    .ok_or_else(denied)?;
                (role, books_permission(op, role, &body)?)
            }
        } else {
            let role = scope.operations.as_deref().ok_or_else(denied)?;
            let edit = operations_permission(method, uri.path(), &body)?;
            let is_revisions = uri.path() == "/api/engineering/revisions";
            if is_revisions
                && (!self.allows_revisions()
                    || (method == "POST" && uri.query().is_some())
                    || body.as_object().is_some_and(|object| {
                        object.keys().any(|key| {
                            !matches!(
                                key.as_str(),
                                "action"
                                    | "part"
                                    | "id"
                                    | "expected_version"
                                    | "prompt"
                                    | "constraints"
                                    | "note"
                                    | "reason"
                                    | "confirm"
                                    | "proposal_id"
                                    | "proposal_digest"
                            )
                        })
                    }))
            {
                return Err(denied());
            }
            if edit
                && (role == "auditor"
                    || (self.state.mode() == WorkspaceMode::BareReadOnly && !is_revisions))
            {
                return Err(denied());
            }
            (role, edit)
        };
        if edit && req.request_id.is_none() {
            return Err(ApiError::new(
                "bad_request",
                "POST needs a unique request_id.",
            ));
        }

        let device = &self.summary.device_id;
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header("x-bomcad-actor", format!("paired-{device}"))
            .header("x-bomcad-role", role);
        if !scope.companies.is_empty() {
            builder = builder.header("x-bomcad-companies", scope.companies.join(","));
        }
        if !scope.plants.is_empty() {
            builder = builder.header("x-bomcad-plants", scope.plants.join(","));
        }
        let bytes = serde_json::to_vec(&body).map_err(|_| bad_request())?;
        if bytes.len() > 512 * 1024 {
            return Err(bad_request());
        }
        let request = builder
            .body(if method == "GET" {
                Body::empty()
            } else {
                Body::from(bytes)
            })
            .map_err(|_| bad_request())?;
        let edit_key = if edit {
            let id = req.request_id.as_deref().ok_or_else(bad_request)?;
            let key = sha256(&serde_json::to_vec(&(device, root, id)).map_err(|_| bad_request())?);
            let fingerprint =
                sha256(&serde_json::to_vec(&(method, req.path, body)).map_err(|_| bad_request())?);
            if let Some((hash, result)) = self.replies.lock().map_err(|_| denied())?.get(&key) {
                if hash != fingerprint {
                    return Err(ApiError::new(
                        "conflict",
                        "That request_id belongs to another edit.",
                    ));
                }
                return Ok(result);
            }
            mutations.reserve(key, fingerprint)?;
            Some((key, fingerprint))
        } else {
            None
        };
        let res = self
            .router
            .clone()
            .oneshot(request)
            .await
            .map_err(|_| denied())?;
        let status = res.status().as_u16();
        if let Some((key, _)) = edit_key
            && (400..500).contains(&status)
        {
            mutations.release(&key);
        }
        let content_type = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let is_binary = method == "GET"
            && status == 200
            && matches!(
                media_type.as_str(),
                "application/octet-stream"
                    | "application/pdf"
                    | "image/png"
                    | "image/webp"
                    | "image/jpeg"
            );
        let max_body = if is_binary {
            MAX_BINARY_RESPONSE_BYTES
        } else {
            MAX_JSON_RESPONSE_BYTES
        };
        let bytes = to_bytes(res.into_body(), max_body)
            .await
            .map_err(|_| ApiError::new("too_large", "Open this item on the Mac."))?;
        if is_binary {
            return Ok(
                json!({"status":status, "content_type":content_type, "body_base64":STANDARD.encode(&bytes)}),
            );
        }
        let mut payload: Value = serde_json::from_slice(&bytes).unwrap_or_else(
            |_| json!({"ok":false,"error":"The server could not process this request."}),
        );
        if list && payload["ok"] == true {
            let summary = payload["data"].take();
            payload["data"] = json!({"count":1, "vaults":[{"slug":scope.vault,"summary":summary}]});
        }
        scrub(&mut payload, &root.to_string_lossy());
        let result = json!({"status":status, "body":payload});
        let wire_size = serde_json::to_vec(&result)
            .map(|encoded| encoded.len())
            .unwrap_or(usize::MAX);
        if wire_size > MAX_RPC_RESULT_BYTES {
            return Err(ApiError::new("too_large", "Open this item on the Mac."));
        }
        if let Some((key, hash)) = edit_key
            && (200..400).contains(&status)
        {
            self.replies
                .lock()
                .map_err(|_| denied())?
                .insert(key, hash, result.clone(), wire_size);
        }
        Ok(result)
    }
}

fn valid_query(uri: &Uri) -> bool {
    uri.query().is_none_or(|query| {
        query.split('&').all(|field| {
            let key = field.split('=').next().unwrap_or_default();
            key.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.[]".contains(&b))
                && !forbidden_key(key)
        })
    })
}

fn forbidden_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("x-bomcad-")
        || key.ends_with("_path")
        || key.ends_with("_dir")
        || matches!(
            key.as_str(),
            "actor"
                | "actor_id"
                | "display_name"
                | "role"
                | "roles"
                | "user"
                | "user_id"
                | "sign_off"
                | "headers"
                | "authorization"
                | "path"
                | "file"
                | "workspace"
                | "root"
                | "vault_path"
                | "project"
                | "op"
        )
}

fn forbidden_fields_for(method: &str, path: &str, value: &Value) -> bool {
    let allow_top_level_account_role =
        method == "POST" && path == "/api/books/op/books.accounts.create";
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| {
            if allow_top_level_account_role && k == "role" {
                !v.is_string()
            } else {
                forbidden_key(k) || forbidden_fields(v)
            }
        }),
        _ => true,
    }
}

fn forbidden_fields(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| forbidden_key(k) || forbidden_fields(v)),
        Value::Array(values) => values.iter().any(forbidden_fields),
        _ => false,
    }
}

fn scrub(value: &mut Value, root: &str) {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| {
                !key.ends_with("_path")
                    && !key.ends_with("_dir")
                    && !matches!(key.as_str(), "path" | "root" | "linked_cad_project")
            });
            for v in map.values_mut() {
                scrub(v, root);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(|v| scrub(v, root)),
        Value::String(s)
            if s.contains(root)
                || s.contains("/Users/")
                || s.contains("/private/")
                || s.contains("/home/") =>
        {
            *s = "Available on the Mac.".to_owned();
        }
        _ => {}
    }
}

/// True for durable edits. The router still checks the granted role and scope.
fn operations_permission(method: &str, path: &str, body: &Value) -> Result<bool, ApiError> {
    match (method, path) {
        ("POST", "/api/engineering/revisions")
            if matches!(
                body["action"].as_str(),
                Some(
                    "request"
                        | "create"
                        | "correct"
                        | "update"
                        | "withdraw"
                        | "approve"
                        | "reject"
                )
            ) =>
        {
            Ok(true)
        }
        (
            "GET",
            "/api/docs/pdf/po"
            | "/api/docs/pdf/packing-slip"
            | "/api/docs/pdf/commercial-invoice"
            | "/api/docs/pdf/coc"
            | "/api/docs/pdf/hybrid-facturx"
            | "/api/docs/pdf/traveler",
        ) => Ok(false),
        (
            "GET",
            "/api/engineering"
            | "/api/engineering/fit"
            | "/api/engineering/model"
            | "/api/engineering/print"
            | "/api/engineering/materials"
            | "/api/engineering/revisions"
            | "/api/engineering/review"
            | "/api/overview"
            | "/api/parts"
            | "/api/events"
            | "/api/ledger/stock"
            | "/api/finance/journal"
            | "/api/finance/periods"
            | "/api/finance/trial-balance"
            | "/api/finance/statements"
            | "/api/finance/consolidation"
            | "/api/mrp/md04"
            | "/api/ops/work-orders"
            | "/api/procure/orders"
            | "/api/ecm/ecos"
            | "/api/eto/projects"
            | "/api/sales/orders"
            | "/api/field/assets"
            | "/api/sap/audit"
            | "/api/configurator/families"
            | "/api/docs/catalog"
            | "/api/wms/overview"
            | "/api/mes/stations"
            | "/api/maintenance/overview"
            | "/api/wire/samples"
            | "/api/copilots/queue"
            | "/api/compliance/artifacts",
        ) => Ok(false),
        ("GET", p)
            if p.strip_prefix("/api/parts/")
                .and_then(|id| id.strip_suffix("/360"))
                .is_some_and(safe_path_id) =>
        {
            Ok(false)
        }
        (
            "POST",
            "/api/mrp/what-if" | "/api/sales/atp" | "/api/wms/putaway" | "/api/wire/parse",
        ) => Ok(false),
        ("POST", "/api/field/pick-spare") => Ok(body["preview_only"] != true),
        ("POST", "/api/wms/scan") => Ok(!body["command"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("ParseBarcode"))),
        (
            "POST",
            "/api/procure/orders"
            | "/api/procure/receive"
            | "/api/sales/sto-rescue"
            | "/api/mes/operation"
            | "/api/mes/genealogy"
            | "/api/mes/qa"
            | "/api/maintenance/meter"
            | "/api/maintenance/breakdown"
            | "/api/finance/journal"
            | "/api/copilots/run/shortage"
            | "/api/copilots/run/invoice-match"
            | "/api/copilots/run/sap-repair",
        ) => Ok(true),
        ("POST", p)
            if p.strip_prefix("/api/copilots/proposals/")
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(id, action)| {
                    safe_path_id(id) && matches!(action, "approve" | "reject" | "execute")
                }) =>
        {
            Ok(true)
        }
        ("POST", p)
            if p.strip_prefix("/api/finance/journal/")
                .and_then(|rest| rest.strip_suffix("/reverse"))
                .is_some_and(safe_path_id) =>
        {
            Ok(true)
        }
        _ => Err(denied()),
    }
}

fn books_permission(op: &str, role: &str, body: &Value) -> Result<bool, ApiError> {
    match op {
        "vault.summary" | "dashboard" | "accounts.list" | "po.list" | "receipts_po.list"
        | "bills.list" | "builds.list" | "stock.list" | "estimates.list" | "shipments.list"
        | "invoices.list" | "statements.list" | "reconcile.status" | "receipts.list"
        | "tax.quote" | "reports.statements" | "quote.list" => Ok(false),
        "accounts.create"
        | "accounts.rename"
        | "accounts.deactivate"
        | "opening.record"
        | "transfer.record"
        | "po.create"
        | "po.receive"
        | "bills.record"
        | "bills.pay"
        | "bills.credit"
        | "builds.record"
        | "estimates.create"
        | "shipments.record"
        | "invoices.create"
        | "invoices.credit"
        | "payments.collect"
        | "statements.match"
        | "statements.create_and_match"
        | "reconcile.complete"
        | "reconcile.reopen"
        | "receipts.approve"
        | "quote.compare"
        | "period.close"
            if role == "accountant" && body["confirmed"] == true =>
        {
            Ok(true)
        }
        _ => Err(denied()),
    }
}

#[cfg(test)]
mod tests;
