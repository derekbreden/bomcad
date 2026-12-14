//! HTTP server for Bomcad.
//!
//! Declares every route once in [`routes::route_table`], enforces authentication and RBAC in
//! [`caller`] before handler code runs, and generates the OpenAPI 3.1 contract from the same
//! typed route table.

#![forbid(unsafe_code)]

pub mod caller;
pub mod contract;
pub mod envelope;
pub mod handlers;
pub mod router;
pub mod routes;
pub mod schema;
pub mod state;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::Request;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, ORIGIN, VARY,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bomcad_auth::{AuthService, AuthStore, CorsPolicy};
use bomcad_erp_core::{ErpError, ErpResult};
use bomcad_integrations::vault::MasterKey;
use bomcad_platform_db::TenantRegistry;
use uuid::Uuid;

use crate::envelope::HEADER_REQUEST_ID;
use crate::routes::build_http_router;

pub use caller::{
    Access, Gate, PublicContext, Session, SessionCookie, SignedWebhookContext, TenantContext,
};
pub use contract::openapi_json;
pub use envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, RawJson, RawReply,
    SseReply,
};
pub use router::{RouteDoc, RouteEntry, RouteTable};
pub use routes::route_table;
pub use state::App;

tokio::task_local! {
    static CURRENT_REQUEST_ID: String;
}

pub(crate) fn current_request_id() -> Option<String> {
    CURRENT_REQUEST_ID.try_with(Clone::clone).ok()
}

/// Runtime configuration for starting the HTTP server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub workspace: PathBuf,
    pub host: String,
    pub port: u16,
    pub secure_cookies: bool,
    pub cors: CorsPolicy,
}

impl ServerConfig {
    pub fn local(workspace: impl AsRef<Path>, port: u16) -> Self {
        Self {
            workspace: workspace.as_ref().to_path_buf(),
            host: "127.0.0.1".to_string(),
            port,
            secure_cookies: false,
            cors: CorsPolicy::for_local_port(port),
        }
    }
}

/// Handle returned when booting an [`App`] against a workspace directory.
pub struct BootedServer {
    pub app: App,
    pub loopback_token: String,
    pub data_root: PathBuf,
}

impl BootedServer {
    /// Binds the TCP listener and serves the single route table until shutdown.
    pub async fn serve(self, host: &str, port: u16) -> ErpResult<()> {
        let router = build_http_router(self.app);
        let addr: SocketAddr = format!("{host}:{port}").parse().map_err(|e| {
            bomcad_erp_core::ErpError::Validation(format!("invalid bind address: {e}"))
        })?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(listener, router).await?;
        Ok(())
    }
}

/// Returns the canonical Bomcad storage directory inside `workspace`.
pub fn data_root(workspace: &Path) -> PathBuf {
    workspace.join(".bomcad")
}

/// Opens the workspace's single `auth.sqlite` and `TenantRegistry`, returning a ready [`App`].
pub fn boot_local_workspace(config: &ServerConfig) -> ErpResult<BootedServer> {
    let root = data_root(&config.workspace);
    let auth_store = AuthStore::open_in_dir(&root)?;
    let (auth_service, loopback_token) =
        AuthService::local_single_owner(auth_store, "local-owner", "Local Owner")?;
    let tenants = TenantRegistry::open(&root)?;
    let vault_key = MasterKey::load_or_create_in_dir(&root)
        .map_err(|e| ErpError::Storage(format!("loading vault master key: {e}")))?;
    let app = App::new(
        Arc::new(auth_service),
        Arc::new(tenants),
        config.cors.clone(),
        config.secure_cookies,
    )
    .with_workspace_root(config.workspace.clone())
    .with_vault_master_key(vault_key);
    Ok(BootedServer {
        app,
        loopback_token,
        data_root: root,
    })
}

/// Enforces strict CORS allowlisting and attaches an `X-Request-Id` header and JSON body
/// `request_id` to every response.
pub(crate) async fn cors_and_request_id(
    cors: CorsPolicy,
    req: Request,
    next: Next,
) -> Response {
    let req_id = req
        .headers()
        .get(&HEADER_REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(ToString::to_string)
        .unwrap_or_else(|| Uuid::now_v7().to_string());

    let origin = req
        .headers()
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);

    CURRENT_REQUEST_ID
        .scope(req_id.clone(), async move {
            if let Some(ref origin_val) = origin
                && !cors.is_origin_allowed(origin_val)
            {
                let mut resp = ApiError::forbidden(
                    "ORIGIN_NOT_ALLOWED",
                    format!("origin '{origin_val}' is not permitted by server CORS policy"),
                )
                .into_response();
                attach_request_id(&mut resp, &req_id);
                return resp;
            }

            if req.method() == Method::OPTIONS
                && let Some(ref origin_val) = origin
            {
                let mut resp = StatusCode::NO_CONTENT.into_response();
                attach_cors_headers(&mut resp, origin_val);
                attach_request_id(&mut resp, &req_id);
                return resp;
            }

            let mut resp = next.run(req).await;
            if let Some(ref origin_val) = origin {
                attach_cors_headers(&mut resp, origin_val);
            }
            attach_request_id(&mut resp, &req_id);
            resp
        })
        .await
}

fn attach_cors_headers(resp: &mut Response, origin: &str) {
    let headers = resp.headers_mut();
    if let Ok(val) = HeaderValue::from_str(origin) {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, val);
    }
    headers.insert(
        ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
    headers.insert(
        ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
    );
    headers.insert(
        ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Authorization, Content-Type, X-Request-Id"),
    );
    headers.insert(VARY, HeaderValue::from_static("Origin"));
}

fn attach_request_id(resp: &mut Response, req_id: &str) {
    if let Ok(val) = HeaderValue::from_str(req_id) {
        resp.headers_mut().insert(HEADER_REQUEST_ID, val);
    }
}
