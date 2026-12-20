//! HTTP server for Bomcad.
//!
//! Declares every route once in [`routes::route_table`], enforces authentication and RBAC in
//! [`caller`] before handler code runs, and generates the OpenAPI 3.1 contract from the same
//! typed route table.

#![forbid(unsafe_code)]

pub mod assets;
pub mod caller;
pub mod contract;
pub mod envelope;
pub mod gate;
pub mod handlers;
pub mod idempotency;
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
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS, ORIGIN, VARY,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bomcad_auth::{
    AuthMode, AuthService, AuthStore, CorsPolicy, computer_account_full_name, sha256_hex,
};
use bomcad_erp_core::{ErpError, ErpResult};
use bomcad_integrations::vault::MasterKey;
use bomcad_platform_db::TenantRegistry;
use uuid::Uuid;

use crate::assets::{locate_web_app_dir, locate_web_viewer_dir};
use crate::envelope::HEADER_REQUEST_ID;

/// Environment variable supplying optional comma-separated exact CORS origins.
pub const ENV_CORS_ORIGINS: &str = "BOMCAD_CORS_ORIGINS";
/// Environment variable supplying a desktop-minted loopback exchange secret.
pub const ENV_LOOPBACK_TOKEN: &str = "BOMCAD_LOOPBACK_TOKEN";
/// Environment variable selecting `"multi_user"` authentication mode.
pub const ENV_AUTH_MODE: &str = "BOMCAD_AUTH_MODE";
/// Environment variable enabling the `Secure` attribute on session cookies.
pub const ENV_SECURE_COOKIES: &str = "BOMCAD_SECURE_COOKIES";
/// Default loopback HTTP port for `bomcad serve`.
pub const DEFAULT_PORT: u16 = 3480;
/// Minimum required length for an externally supplied loopback secret.
pub const MIN_LOOPBACK_TOKEN_LEN: usize = 32;

pub use caller::{
    Access, PublicContext, Session, SessionCookie, SignedWebhookContext, TenantContext,
};
pub use contract::{openapi_json, openapi_yaml};
pub use envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, RawJson, RawReply,
    SseReply,
};
pub use router::{RouteDoc, RouteEntry, RouteTable};
pub use routes::{build_router, route_table};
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
    pub data_root: Option<PathBuf>,
    pub host: String,
    pub port: u16,
    pub secure_cookies: bool,
    pub cors: CorsPolicy,
    pub web_dir: Option<PathBuf>,
    pub serve_assets: bool,
    pub auth_mode: Option<AuthMode>,
}

impl ServerConfig {
    pub fn local(workspace: impl AsRef<Path>, port: u16) -> Self {
        Self {
            workspace: workspace.as_ref().to_path_buf(),
            data_root: None,
            host: "127.0.0.1".to_string(),
            port,
            secure_cookies: false,
            cors: CorsPolicy::for_local_port(port),
            web_dir: None,
            serve_assets: true,
            auth_mode: None,
        }
    }

    pub fn with_data_root(mut self, data_root: impl Into<PathBuf>) -> Self {
        self.data_root = Some(data_root.into());
        self
    }

    pub fn with_host(mut self, host: impl Into<String>) -> Self {
        self.host = host.into();
        self
    }

    pub fn with_web_dir(mut self, web_dir: Option<PathBuf>) -> Self {
        self.web_dir = web_dir;
        self
    }

    pub fn with_serve_assets(mut self, serve_assets: bool) -> Self {
        self.serve_assets = serve_assets;
        self
    }

    pub fn with_auth_mode(mut self, auth_mode: Option<AuthMode>) -> Self {
        self.auth_mode = auth_mode;
        self
    }

    pub fn with_secure_cookies(mut self, secure: bool) -> Self {
        self.secure_cookies = secure;
        self
    }
}

/// Handle returned when booting an [`App`] against a workspace directory.
pub struct BootedServer {
    pub app: App,
    pub loopback_token: String,
    pub data_root: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub viewer_dir: Option<PathBuf>,
    pub serve_assets: bool,
    pub external_loopback_token: bool,
}

impl BootedServer {
    /// Binds the TCP listener and serves API routes and static web assets until shutdown.
    pub async fn serve(self, host: &str, port: u16) -> ErpResult<()> {
        let addr: SocketAddr = format!("{host}:{port}").parse().map_err(|e| {
            ErpError::Validation(format!("invalid bind address: {e}"))
        })?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let bound = listener.local_addr()?;
        let is_local_owner = self.app.auth().mode().is_local_single_owner();
        let show_signin_url = is_local_owner
            && !self.external_loopback_token
            && !self.loopback_token.is_empty();
        let token = self.loopback_token.clone();
        let workspace_display = self
            .app
            .workspace_root()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| self.data_root.display().to_string());
        eprintln!("bomcad listening on http://{bound} · workspace={workspace_display}");
        if show_signin_url {
            eprintln!("Open in browser (auto sign-in): http://{bound}/?loopback_token={token}");
        }
        let app = build_router(self.app);
        axum::serve(listener, app).await?;
        Ok(())
    }

    /// Creates a reusable in-process HTTP dispatcher for this booted workspace.
    pub fn in_process(&self) -> InProcessServer {
        InProcessServer::new(self.app.clone())
    }
}

/// Reusable in-process HTTP dispatcher backed by [`build_router`].
#[derive(Clone)]
pub struct InProcessServer {
    inner: axum::Router,
}

impl InProcessServer {
    pub fn new(app: App) -> Self {
        Self {
            inner: build_router(app),
        }
    }

    pub async fn send(&self, request: Request) -> Response {
        use tower::ServiceExt;
        self.inner
            .clone()
            .oneshot(request)
            .await
            .expect("infallible axum response")
    }
}

/// Boots the workspace and serves HTTP + SSE + static web assets until shutdown.
pub async fn serve(config: ServerConfig, host: &str, port: u16) -> ErpResult<()> {
    boot_local_workspace(&config)?.serve(host, port).await
}

/// Returns the canonical Bomcad storage directory inside `workspace`.
pub fn data_root(workspace: &Path) -> PathBuf {
    workspace.join(".bomcad")
}

fn env_flag_true(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn resolve_cors_with_env(config: &ServerConfig) -> ErpResult<CorsPolicy> {
    let extra = std::env::var(ENV_CORS_ORIGINS).ok();
    if extra.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        CorsPolicy::from_env_csv(config.port, extra.as_deref())
    } else {
        config.cors.validate()?;
        Ok(config.cors.clone())
    }
}

/// Opens the workspace's single `auth.sqlite` and `TenantRegistry`, returning a ready [`App`].
pub fn boot_local_workspace(config: &ServerConfig) -> ErpResult<BootedServer> {
    let root = config
        .data_root
        .clone()
        .unwrap_or_else(|| data_root(&config.workspace));
    let cors = resolve_cors_with_env(config)?;
    let secure_cookies = config.secure_cookies || env_flag_true(ENV_SECURE_COOKIES);
    bomcad_platform_db::recovery::prepare_release(&root, env!("CARGO_PKG_VERSION"))?;
    let mut auth_store = AuthStore::open_in_dir(&root)?;

    let env_multi_user = std::env::var(ENV_AUTH_MODE)
        .ok()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("multi_user"));
    let requested_mode = config
        .auth_mode
        .clone()
        .or_else(|| env_multi_user.then_some(AuthMode::MultiUser));

    if let Some(owner) = std::env::var_os("BOMCAD_HOSTED_OWNER") {
        if !matches!(requested_mode, Some(AuthMode::MultiUser)) || !secure_cookies {
            return Err(ErpError::Validation(
                "Hosting requires team sign-in and secure cookies.".into(),
            ));
        }
        auth_store.configure_hosting(&owner.to_string_lossy())?;
    } else if auth_store.is_hosted_workspace()? {
        return Err(ErpError::Validation(
            "Set the hosted owner to start this workspace.".into(),
        ));
    }
    let (auth_service, loopback_token, external_loopback_token) = match requested_mode {
        Some(mode) => {
            let svc = AuthService::new(auth_store, mode)?;
            (svc, String::new(), false)
        }
        None => {
            let env_token = std::env::var(ENV_LOOPBACK_TOKEN)
                .ok()
                .map(|raw| raw.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(raw_token) = env_token {
                if raw_token.len() < MIN_LOOPBACK_TOKEN_LEN
                    || raw_token
                        .bytes()
                        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
                {
                    return Err(ErpError::Validation(format!(
                        "{ENV_LOOPBACK_TOKEN} must be at least {MIN_LOOPBACK_TOKEN_LEN} non-whitespace characters"
                    )));
                }
                let mode = AuthMode::LocalSingleOwner {
                    loopback_token_hash: sha256_hex(&raw_token),
                    owner_user_id: "local-owner".to_string(),
                };
                let svc = AuthService::new(auth_store, mode)?;
                (svc, raw_token, true)
            } else {
                let (svc, raw_token) = AuthService::local_single_owner(auth_store, "local-owner")?;
                (svc, raw_token, false)
            }
        }
    };
    if let Some(name) = computer_account_full_name() {
        auth_service.name_unnamed_owner(&name)?;
    }

    let tenants = TenantRegistry::open(&root)?;
    let vault_key = MasterKey::load_or_create_in_dir(&root)
        .map_err(|e| ErpError::Storage(format!("loading vault master key: {e}")))?;
    let web_dir = if config.serve_assets {
        locate_web_app_dir(config.web_dir.as_deref(), &config.workspace)
    } else {
        None
    };
    let viewer_dir = if config.serve_assets {
        locate_web_viewer_dir(web_dir.as_deref(), &config.workspace)
    } else {
        None
    };
    let app = App::new(
        Arc::new(auth_service),
        Arc::new(tenants),
        cors,
        secure_cookies,
    )
    .with_workspace_root(config.workspace.clone())
    .with_assets(web_dir.clone(), viewer_dir.clone(), config.serve_assets)
    .with_vault_master_key(vault_key);

    Ok(BootedServer {
        app,
        loopback_token,
        data_root: root,
        web_dir,
        viewer_dir,
        serve_assets: config.serve_assets,
        external_loopback_token,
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
        HeaderValue::from_static("Authorization, Content-Type, X-Request-Id, Idempotency-Key"),
    );
    headers.insert(
        ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("X-Request-Id, Idempotency-Replayed"),
    );
    headers.insert(VARY, HeaderValue::from_static("Origin"));
}

fn attach_request_id(resp: &mut Response, req_id: &str) {
    if let Ok(val) = HeaderValue::from_str(req_id) {
        resp.headers_mut().insert(HEADER_REQUEST_ID, val);
    }
}
