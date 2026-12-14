use std::collections::BTreeMap;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequest, FromRequestParts, Request, State};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;

use crate::caller::{Access, Gate, RouteGate};
use crate::envelope::ApiError;
use crate::handlers::{auth, issues, system, tenants};
use crate::state::App;

/// Metadata describing one route for OpenAPI generation and TypeScript client emission.
#[derive(Debug, Clone, Copy)]
pub struct RouteDoc {
    pub area: &'static str,
    pub operation_id: &'static str,
    pub summary: &'static str,
    pub request_schema: Option<&'static str>,
    pub response_schema: &'static str,
    pub success_status: u16,
}

impl RouteDoc {
    pub const fn new(
        area: &'static str,
        operation_id: &'static str,
        summary: &'static str,
        response_schema: &'static str,
    ) -> Self {
        Self {
            area,
            operation_id,
            summary,
            request_schema: None,
            response_schema,
            success_status: 200,
        }
    }

    pub const fn with_body(mut self, request_schema: &'static str) -> Self {
        self.request_schema = Some(request_schema);
        self
    }

    pub const fn returns_created(mut self) -> Self {
        self.success_status = 201;
        self
    }
}

/// Inspectable metadata entry recorded for every route in [`RouteTable`].
#[derive(Debug, Clone)]
pub struct RouteEntry {
    pub method: Method,
    pub path: &'static str,
    pub access: Access,
    pub doc: RouteDoc,
}

/// Pair of HTTP verb and handler function passed into [`RouteTable::route`].
pub struct MethodHandler<H> {
    pub method: Method,
    pub handler: H,
}

pub fn get<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::GET,
        handler,
    }
}

pub fn post<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::POST,
        handler,
    }
}

pub fn patch<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::PATCH,
        handler,
    }
}

pub fn put<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::PUT,
        handler,
    }
}

pub fn delete<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::DELETE,
        handler,
    }
}

type BoxedEndpoint = Arc<
    dyn Fn(App, Request<Body>) -> Pin<Box<dyn Future<Output = Response> + Send>> + Send + Sync,
>;

/// Marker distinguishing handlers whose final argument extracts from request parts vs body.
pub struct ViaParts;
pub struct ViaBody;

/// Trait linking a handler's first argument type (`Ctx`) to the gate's produced context type.
pub trait BoundHandler<Ctx, Args>: Clone + Send + Sync + 'static {
    fn invoke(
        self,
        ctx: Ctx,
        app: App,
        req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>>;
}

impl<Ctx, F, Fut, Res> BoundHandler<Ctx, ()> for F
where
    Ctx: Send + 'static,
    F: FnOnce(Ctx) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
{
    fn invoke(
        self,
        ctx: Ctx,
        _app: App,
        _req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(async move { self(ctx).await.into_response() })
    }
}

impl<Ctx, F, Fut, Res, A> BoundHandler<Ctx, (ViaParts, A)> for F
where
    Ctx: Send + 'static,
    F: FnOnce(Ctx, A) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
    A: FromRequestParts<App> + Send + 'static,
{
    fn invoke(
        self,
        ctx: Ctx,
        app: App,
        req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(async move {
            let (mut parts, _body) = req.into_parts();
            let a = match A::from_request_parts(&mut parts, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            self(ctx, a).await.into_response()
        })
    }
}

impl<Ctx, F, Fut, Res, A> BoundHandler<Ctx, (ViaBody, A)> for F
where
    Ctx: Send + 'static,
    F: FnOnce(Ctx, A) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
    A: FromRequest<App> + Send + 'static,
{
    fn invoke(
        self,
        ctx: Ctx,
        app: App,
        req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(async move {
            let a = match A::from_request(req, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            self(ctx, a).await.into_response()
        })
    }
}

impl<Ctx, F, Fut, Res, A, B> BoundHandler<Ctx, (ViaParts, A, B)> for F
where
    Ctx: Send + 'static,
    F: FnOnce(Ctx, A, B) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
    A: FromRequestParts<App> + Send + 'static,
    B: FromRequestParts<App> + Send + 'static,
{
    fn invoke(
        self,
        ctx: Ctx,
        app: App,
        req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(async move {
            let (mut parts, _body) = req.into_parts();
            let a = match A::from_request_parts(&mut parts, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            let b = match B::from_request_parts(&mut parts, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            self(ctx, a, b).await.into_response()
        })
    }
}

impl<Ctx, F, Fut, Res, A, B> BoundHandler<Ctx, (ViaBody, A, B)> for F
where
    Ctx: Send + 'static,
    F: FnOnce(Ctx, A, B) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
    A: FromRequestParts<App> + Send + 'static,
    B: FromRequest<App> + Send + 'static,
{
    fn invoke(
        self,
        ctx: Ctx,
        app: App,
        req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(async move {
            let (mut parts, body) = req.into_parts();
            let a = match A::from_request_parts(&mut parts, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            let req = Request::from_parts(parts, body);
            let b = match B::from_request(req, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            self(ctx, a, b).await.into_response()
        })
    }
}

impl<Ctx, F, Fut, Res, A, B, C> BoundHandler<Ctx, (ViaBody, A, B, C)> for F
where
    Ctx: Send + 'static,
    F: FnOnce(Ctx, A, B, C) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoResponse,
    A: FromRequestParts<App> + Send + 'static,
    B: FromRequestParts<App> + Send + 'static,
    C: FromRequest<App> + Send + 'static,
{
    fn invoke(
        self,
        ctx: Ctx,
        app: App,
        req: Request<Body>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(async move {
            let (mut parts, body) = req.into_parts();
            let a = match A::from_request_parts(&mut parts, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            let b = match B::from_request_parts(&mut parts, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            let req = Request::from_parts(parts, body);
            let c = match C::from_request(req, &app).await {
                Ok(v) => v,
                Err(rej) => return rej.into_response(),
            };
            self(ctx, a, b, c).await.into_response()
        })
    }
}

/// Single authoritative table of every route the HTTP server answers.
///
/// Builds the Axum router, the OpenAPI 3.1 contract, the TypeScript client manifest, and the
/// automated RBAC security test suite from the same list of entries.
pub struct RouteTable {
    entries: Vec<RouteEntry>,
    endpoints: Vec<(&'static str, Method, BoxedEndpoint)>,
    _marker: PhantomData<()>,
}

impl RouteTable {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            endpoints: Vec::new(),
            _marker: PhantomData,
        }
    }

    pub fn entries(&self) -> &[RouteEntry] {
        &self.entries
    }

    /// Registers one `(method, path)` endpoint bound at compile time to its [`RouteGate`].
    pub fn route<G, H, Args>(
        mut self,
        path: &'static str,
        method_handler: MethodHandler<H>,
        gate: G,
        doc: RouteDoc,
    ) -> Self
    where
        G: RouteGate,
        H: BoundHandler<G::Context, Args>,
    {
        let access = gate.access();
        let method = method_handler.method;
        let handler = method_handler.handler;

        assert!(
            !self
                .entries
                .iter()
                .any(|e| e.path == path && e.method == method),
            "duplicate route registration for {method} {path}"
        );

        let endpoint: BoxedEndpoint = Arc::new(move |app: App, req: Request<Body>| {
            let gate = gate.clone();
            let handler = handler.clone();
            Box::pin(async move {
                let (mut parts, body) = req.into_parts();
                let ctx = match gate.authorize(&app, &mut parts).await {
                    Ok(ctx) => ctx,
                    Err(err) => return err.into_response(),
                };
                let req = Request::from_parts(parts, body);
                handler.invoke(ctx, app, req).await
            })
        });

        self.entries.push(RouteEntry {
            method: method.clone(),
            path,
            access,
            doc,
        });
        self.endpoints.push((path, method, endpoint));
        self
    }

    /// Compiles every entry in this table into one Axum [`Router`].
    pub fn into_router(self, app: App) -> Router {
        let mut by_path: BTreeMap<&'static str, MethodRouter<App>> = BTreeMap::new();

        for (path, method, endpoint) in self.endpoints {
            let mr = by_path.remove(path).unwrap_or_default();
            let mr = attach_method(mr, method, endpoint);
            by_path.insert(path, mr);
        }

        let mut router = Router::new();
        for (path, mr) in by_path {
            let mr = mr.fallback(method_not_allowed_handler);
            router = axum::Router::route(router, path, mr);
        }

        router
            .fallback(route_not_found_handler)
            .with_state(app)
    }
}

impl Default for RouteTable {
    fn default() -> Self {
        Self::new()
    }
}

fn attach_method(
    mr: MethodRouter<App>,
    method: Method,
    endpoint: BoxedEndpoint,
) -> MethodRouter<App> {
    let run = move |State(app): State<App>, req: Request<Body>| {
        let endpoint = Arc::clone(&endpoint);
        async move { endpoint(app, req).await }
    };
    match method {
        Method::GET => mr.get(run),
        Method::POST => mr.post(run),
        Method::PATCH => mr.patch(run),
        Method::PUT => mr.put(run),
        Method::DELETE => mr.delete(run),
        other => panic!("unsupported HTTP method in RouteTable: {other}"),
    }
}

async fn route_not_found_handler() -> Response {
    ApiError::not_found("ROUTE_NOT_FOUND", "no route matches this path").into_response()
}

async fn method_not_allowed_handler() -> Response {
    ApiError::method_not_allowed().into_response()
}

/// The single route table for the Bomcad HTTP server.
pub fn route_table() -> RouteTable {
    RouteTable::new()
        // System
        .route(
            "/api/status",
            get(system::health),
            Gate::public(),
            RouteDoc::new("system", "health", "Server health status", "HealthStatus"),
        )
        .route(
            "/api/openapi.json",
            get(system::openapi_json),
            Gate::public(),
            RouteDoc::new(
                "system",
                "openapi_json",
                "Generated OpenAPI 3.1 contract in JSON",
                "OpenApiDocument",
            ),
        )
        // Auth & sessions
        .route(
            "/api/auth/login",
            post(auth::login),
            Gate::public(),
            RouteDoc::new("auth", "login", "Sign in with email and password", "SessionReply")
                .with_body("LoginRequest"),
        )
        .route(
            "/api/auth/loopback-exchange",
            post(auth::loopback_exchange),
            Gate::public(),
            RouteDoc::new(
                "auth",
                "loopback_exchange",
                "Exchange per-launch loopback token for a session cookie",
                "SessionReply",
            )
            .with_body("LoopbackExchangeRequest"),
        )
        .route(
            "/api/auth/logout",
            post(auth::logout),
            Gate::public(),
            RouteDoc::new("auth", "logout", "Revoke current session cookie", "LogoutReply"),
        )
        .route(
            "/api/auth/me",
            get(auth::me),
            Gate::signed_in(),
            RouteDoc::new("auth", "me", "Signed-in user identity and memberships", "MeReply"),
        )
        // Tenants & membership
        .route(
            "/api/tenants",
            get(tenants::list_tenants),
            Gate::signed_in(),
            RouteDoc::new("tenants", "list_tenants", "List authorized tenant vaults", "TenantList"),
        )
        .route(
            "/api/tenants",
            post(tenants::create_tenant),
            Gate::signed_in(),
            RouteDoc::new("tenants", "create_tenant", "Create a new tenant vault", "TenantDescriptor")
                .with_body("CreateTenantRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/members/{user_id}",
            get(tenants::get_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "get_member", "Get a user's tenant RBAC membership", "TenantMemberEntry"),
        )
        .route(
            "/api/tenants/{tenant}/members",
            post(tenants::grant_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "grant_member", "Grant or update a tenant membership", "TenantMembership")
                .with_body("GrantMemberRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/members/{user_id}",
            delete(tenants::revoke_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "revoke_member", "Revoke a user's tenant membership", "DeletedReply"),
        )
        .route(
            "/api/tenants/{tenant}/tokens",
            get(auth::list_tokens),
            Gate::tenant_read(),
            RouteDoc::new("auth", "list_tokens", "List API and agent tokens for the caller", "TokenList"),
        )
        .route(
            "/api/tenants/{tenant}/tokens",
            post(auth::mint_token),
            Gate::tenant_admin(),
            RouteDoc::new("auth", "mint_token", "Mint a scoped API or draft-only agent token", "MintedTokenReply")
                .with_body("MintTokenRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/tokens/{token_id}",
            delete(auth::revoke_token),
            Gate::tenant_admin(),
            RouteDoc::new("auth", "revoke_token", "Revoke an API or agent token", "DeletedReply"),
        )
        // Issue Tracking
        .route(
            "/api/tenants/{tenant}/issues/projects",
            get(issues::list_projects),
            Gate::tenant_read(),
            RouteDoc::new("issues", "list_issue_projects", "List issue projects", "IssueProjectList"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects",
            post(issues::create_project),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "create_issue_project", "Create an issue project", "IssueProject")
                .with_body("CreateProjectRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}",
            get(issues::get_project),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue_project", "Get one issue project", "IssueProject"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}",
            patch(issues::update_project),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "update_issue_project", "Update project settings or workflow", "IssueProject")
                .with_body("UpdateProjectRequest"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/board",
            get(issues::board_view),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue_board", "Get project Kanban or Scrum board", "BoardView"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/metrics",
            get(issues::project_metrics),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue_metrics", "Get project issue metrics and sprint velocity", "ProjectMetrics"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints",
            get(issues::list_sprints),
            Gate::tenant_read(),
            RouteDoc::new("issues", "list_sprints", "List project sprints", "SprintList"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints",
            post(issues::create_sprint),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "create_sprint", "Create a planned sprint", "Sprint")
                .with_body("CreateSprintRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints/{sprint_id}/start",
            post(issues::start_sprint),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "start_sprint", "Start a planned sprint", "Sprint"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints/{sprint_id}/complete",
            post(issues::complete_sprint),
            Gate::tenant_human_write(),
            RouteDoc::new(
                "issues",
                "complete_sprint",
                "Complete an active sprint and roll over open issues",
                "SprintCompletionReport",
            )
            .with_body("CompleteSprintRequest"),
        )
        .route(
            "/api/tenants/{tenant}/issues",
            get(issues::list_issues),
            Gate::tenant_read(),
            RouteDoc::new("issues", "list_issues", "Search and filter issues", "IssuePage"),
        )
        .route(
            "/api/tenants/{tenant}/issues",
            post(issues::create_issue),
            Gate::tenant_write(),
            RouteDoc::new("issues", "create_issue", "Create an issue", "IssueDetail")
                .with_body("CreateIssueRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}",
            get(issues::get_issue),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue", "Get full issue detail", "IssueDetail"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}",
            patch(issues::update_issue),
            Gate::tenant_write(),
            RouteDoc::new("issues", "update_issue", "Update issue fields with CAS check", "IssueDetail")
                .with_body("UpdateIssueRequest"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/transition",
            post(issues::transition_issue),
            Gate::tenant_write(),
            RouteDoc::new("issues", "transition_issue", "Transition an issue through its project workflow", "IssueDetail")
                .with_body("TransitionIssueRequest"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/comments",
            post(issues::add_comment),
            Gate::tenant_write(),
            RouteDoc::new("issues", "add_issue_comment", "Post a comment on an issue", "IssueComment")
                .with_body("AddCommentRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/links",
            post(issues::add_link),
            Gate::tenant_write(),
            RouteDoc::new("issues", "add_issue_link", "Link an issue to another issue or Bomcad entity", "IssueLink")
                .with_body("AddLinkRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/links/{link_id}",
            delete(issues::remove_link),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "remove_issue_link", "Remove an issue link", "DeletedReply"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/attachments",
            post(issues::add_attachment),
            Gate::tenant_write(),
            RouteDoc::new("issues", "add_issue_attachment", "Upload an attachment to an issue", "IssueAttachmentMeta")
                .with_body("AddAttachmentRequest")
                .returns_created(),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/attachments/{attachment_id}",
            get(issues::get_attachment),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue_attachment", "Download an issue attachment", "binary"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/attachments/{attachment_id}",
            delete(issues::delete_attachment),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "delete_issue_attachment", "Delete an issue attachment", "DeletedReply"),
        )
}

/// Builds the complete HTTP server [`Router`] with CORS and request-ID layers attached.
pub fn build_http_router(app: App) -> Router {
    let cors = app.cors().clone();
    route_table()
        .into_router(app)
        .layer(axum::middleware::from_fn(move |req, next| {
            crate::cors_and_request_id(cors.clone(), req, next)
        }))
}
