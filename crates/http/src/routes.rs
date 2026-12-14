use std::collections::BTreeMap;
use std::future::Future;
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
use crate::handlers::{auth, crm, escalations, issues, master, migrations, system, tenants};
use crate::schema::{
    ContractInput, ContractReply, HandlerContract, InputContract, QueryParamSpec, SchemaRegistry,
};
use crate::state::App;

/// Human-facing route metadata paired with compile-time handler schemas.
#[derive(Debug, Clone, Copy)]
pub struct RouteDoc {
    pub area: &'static str,
    pub operation_id: &'static str,
    pub summary: &'static str,
}

impl RouteDoc {
    pub const fn new(area: &'static str, operation_id: &'static str, summary: &'static str) -> Self {
        Self {
            area,
            operation_id,
            summary,
        }
    }
}

/// Inspectable metadata entry recorded for every route in [`RouteTable`].
#[derive(Debug, Clone)]
pub struct RouteEntry {
    pub method: Method,
    pub path: &'static str,
    pub access: Access,
    pub doc: RouteDoc,
    pub contract: HandlerContract,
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

pub fn put<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::PUT,
        handler,
    }
}

pub fn patch<H>(handler: H) -> MethodHandler<H> {
    MethodHandler {
        method: Method::PATCH,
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

fn apply_input(
    input: Option<InputContract>,
    request_body: &mut Option<serde_json::Value>,
    query_params: &mut Vec<QueryParamSpec>,
) {
    match input {
        Some(InputContract::Body(schema)) => *request_body = Some(schema),
        Some(InputContract::Query(params)) => query_params.extend(params),
        None => {}
    }
}

/// Links a handler's context type (`Ctx`), typed inputs, and typed response directly to a route.
pub trait BoundHandler<Ctx, Args>: Clone + Send + Sync + 'static {
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract;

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
    Res: IntoResponse + ContractReply,
{
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract {
        HandlerContract {
            request_body: None,
            query_params: Vec::new(),
            response: Res::describe_reply(schemas),
        }
    }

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
    Res: IntoResponse + ContractReply,
    A: FromRequestParts<App> + ContractInput + Send + 'static,
{
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract {
        let mut request_body = None;
        let mut query_params = Vec::new();
        apply_input(A::describe_input(schemas), &mut request_body, &mut query_params);
        HandlerContract {
            request_body,
            query_params,
            response: Res::describe_reply(schemas),
        }
    }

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
    Res: IntoResponse + ContractReply,
    A: FromRequest<App> + ContractInput + Send + 'static,
{
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract {
        let mut request_body = None;
        let mut query_params = Vec::new();
        apply_input(A::describe_input(schemas), &mut request_body, &mut query_params);
        HandlerContract {
            request_body,
            query_params,
            response: Res::describe_reply(schemas),
        }
    }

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
    Res: IntoResponse + ContractReply,
    A: FromRequestParts<App> + ContractInput + Send + 'static,
    B: FromRequestParts<App> + ContractInput + Send + 'static,
{
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract {
        let mut request_body = None;
        let mut query_params = Vec::new();
        apply_input(A::describe_input(schemas), &mut request_body, &mut query_params);
        apply_input(B::describe_input(schemas), &mut request_body, &mut query_params);
        HandlerContract {
            request_body,
            query_params,
            response: Res::describe_reply(schemas),
        }
    }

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
    Res: IntoResponse + ContractReply,
    A: FromRequestParts<App> + ContractInput + Send + 'static,
    B: FromRequest<App> + ContractInput + Send + 'static,
{
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract {
        let mut request_body = None;
        let mut query_params = Vec::new();
        apply_input(A::describe_input(schemas), &mut request_body, &mut query_params);
        apply_input(B::describe_input(schemas), &mut request_body, &mut query_params);
        HandlerContract {
            request_body,
            query_params,
            response: Res::describe_reply(schemas),
        }
    }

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
    Res: IntoResponse + ContractReply,
    A: FromRequestParts<App> + ContractInput + Send + 'static,
    B: FromRequestParts<App> + ContractInput + Send + 'static,
    C: FromRequest<App> + ContractInput + Send + 'static,
{
    fn describe(schemas: &mut SchemaRegistry) -> HandlerContract {
        let mut request_body = None;
        let mut query_params = Vec::new();
        apply_input(A::describe_input(schemas), &mut request_body, &mut query_params);
        apply_input(B::describe_input(schemas), &mut request_body, &mut query_params);
        apply_input(C::describe_input(schemas), &mut request_body, &mut query_params);
        HandlerContract {
            request_body,
            query_params,
            response: Res::describe_reply(schemas),
        }
    }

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
/// Builds the Axum router, the OpenAPI 3.1 contract, and the automated RBAC security test suite
/// from the same list of typed entries.
pub struct RouteTable {
    entries: Vec<RouteEntry>,
    schemas: SchemaRegistry,
    endpoints: Vec<(&'static str, Method, BoxedEndpoint)>,
}

impl RouteTable {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            schemas: SchemaRegistry::new(),
            endpoints: Vec::new(),
        }
    }

    pub fn entries(&self) -> &[RouteEntry] {
        &self.entries
    }

    pub fn schemas(&self) -> &SchemaRegistry {
        &self.schemas
    }

    /// Registers one `(method, path)` endpoint bound at compile time to its [`RouteGate`] and
    /// handler request/query/response types.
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

        let contract = H::describe(&mut self.schemas);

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
            contract,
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
        Method::PUT => mr.put(run),
        Method::PATCH => mr.patch(run),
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
            RouteDoc::new("system", "health", "Server health status"),
        )
        .route(
            "/api/openapi.json",
            get(system::openapi_json),
            Gate::public(),
            RouteDoc::new("system", "openapi_json", "Generated OpenAPI 3.1 contract in JSON"),
        )
        // Auth & sessions
        .route(
            "/api/auth/login",
            post(auth::login),
            Gate::public(),
            RouteDoc::new("auth", "login", "Sign in with email and password"),
        )
        .route(
            "/api/auth/loopback-exchange",
            post(auth::loopback_exchange),
            Gate::public(),
            RouteDoc::new(
                "auth",
                "loopback_exchange",
                "Exchange per-launch loopback token for a session cookie",
            ),
        )
        .route(
            "/api/auth/logout",
            post(auth::logout),
            Gate::public(),
            RouteDoc::new("auth", "logout", "Revoke current session cookie"),
        )
        .route(
            "/api/auth/me",
            get(auth::me),
            Gate::signed_in(),
            RouteDoc::new("auth", "me", "Signed-in user identity and memberships"),
        )
        // Tenants & membership
        .route(
            "/api/tenants",
            get(tenants::list_tenants),
            Gate::signed_in(),
            RouteDoc::new("tenants", "list_tenants", "List authorized tenant vaults"),
        )
        .route(
            "/api/tenants",
            post(tenants::create_tenant),
            Gate::signed_in_human(),
            RouteDoc::new("tenants", "create_tenant", "Create a new tenant vault"),
        )
        .route(
            "/api/tenants/{tenant}",
            get(tenants::get_tenant),
            Gate::tenant_read(),
            RouteDoc::new("tenants", "get_tenant", "Get tenant health and profile summary"),
        )
        .route(
            "/api/tenants/{tenant}/backup",
            get(tenants::download_backup),
            Gate::tenant_human_any(tenants::BACKUP_DOWNLOAD_PERMS),
            RouteDoc::new("tenants", "download_tenant_backup", "Download a portable tenant backup archive"),
        )
        .route(
            "/api/tenants/{tenant}/backups/restore",
            post(tenants::restore_backup),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "restore_tenant_backup", "Restore a tenant vault from a backup archive"),
        )
        .route(
            "/api/tenants/{tenant}/members",
            get(tenants::list_members),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "list_members", "List all RBAC memberships on a tenant"),
        )
        .route(
            "/api/tenants/{tenant}/members/{user_id}",
            get(tenants::get_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "get_member", "Get a user's tenant RBAC membership"),
        )
        .route(
            "/api/tenants/{tenant}/members",
            post(tenants::grant_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "grant_member", "Grant or update a tenant membership"),
        )
        .route(
            "/api/tenants/{tenant}/members/{user_id}",
            put(tenants::update_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "update_member", "Update a user's tenant RBAC membership"),
        )
        .route(
            "/api/tenants/{tenant}/members/{user_id}",
            delete(tenants::revoke_member),
            Gate::tenant_admin(),
            RouteDoc::new("tenants", "revoke_member", "Revoke a user's tenant membership"),
        )
        .route(
            "/api/tenants/{tenant}/tokens",
            get(auth::list_tokens),
            Gate::tenant_read(),
            RouteDoc::new("auth", "list_tokens", "List API and agent tokens for the caller"),
        )
        .route(
            "/api/tenants/{tenant}/tokens",
            post(auth::mint_token),
            Gate::tenant_admin(),
            RouteDoc::new(
                "auth",
                "mint_token",
                "Mint a scoped API or draft-only agent token",
            ),
        )
        .route(
            "/api/tenants/{tenant}/tokens/{token_id}",
            delete(auth::revoke_token),
            Gate::tenant_admin(),
            RouteDoc::new("auth", "revoke_token", "Revoke an API or agent token"),
        )
        // Issue Tracking
        .route(
            "/api/tenants/{tenant}/issues/projects",
            get(issues::list_projects),
            Gate::tenant_read(),
            RouteDoc::new("issues", "list_issue_projects", "List issue projects"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects",
            post(issues::create_project),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "create_issue_project", "Create an issue project"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}",
            get(issues::get_project),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue_project", "Get one issue project"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}",
            patch(issues::update_project),
            Gate::tenant_human_write(),
            RouteDoc::new(
                "issues",
                "update_issue_project",
                "Update project settings or workflow",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/board",
            get(issues::board_view),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue_board", "Get project Kanban or Scrum board"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/metrics",
            get(issues::project_metrics),
            Gate::tenant_read(),
            RouteDoc::new(
                "issues",
                "get_issue_metrics",
                "Get project issue metrics and sprint velocity",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints",
            get(issues::list_sprints),
            Gate::tenant_read(),
            RouteDoc::new("issues", "list_sprints", "List project sprints"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints",
            post(issues::create_sprint),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "create_sprint", "Create a planned sprint"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints/{sprint_id}/start",
            post(issues::start_sprint),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "start_sprint", "Start a planned sprint"),
        )
        .route(
            "/api/tenants/{tenant}/issues/projects/{project_key}/sprints/{sprint_id}/complete",
            post(issues::complete_sprint),
            Gate::tenant_human_write(),
            RouteDoc::new(
                "issues",
                "complete_sprint",
                "Complete an active sprint and roll over open issues",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues",
            get(issues::list_issues),
            Gate::tenant_read(),
            RouteDoc::new("issues", "list_issues", "Search and filter issues"),
        )
        .route(
            "/api/tenants/{tenant}/issues",
            post(issues::create_issue),
            Gate::tenant_write(),
            RouteDoc::new("issues", "create_issue", "Create an issue"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}",
            get(issues::get_issue),
            Gate::tenant_read(),
            RouteDoc::new("issues", "get_issue", "Get full issue detail"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}",
            patch(issues::update_issue),
            Gate::tenant_write(),
            RouteDoc::new("issues", "update_issue", "Update issue fields with CAS check"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/transition",
            post(issues::transition_issue),
            Gate::tenant_write(),
            RouteDoc::new(
                "issues",
                "transition_issue",
                "Transition an issue through its project workflow",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/comments",
            post(issues::add_comment),
            Gate::tenant_write(),
            RouteDoc::new("issues", "add_issue_comment", "Post a comment on an issue"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/links",
            post(issues::add_link),
            Gate::tenant_write(),
            RouteDoc::new(
                "issues",
                "add_issue_link",
                "Link an issue to another issue or Bomcad entity",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/links/{link_id}",
            delete(issues::remove_link),
            Gate::tenant_human_write(),
            RouteDoc::new("issues", "remove_issue_link", "Remove an issue link"),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/attachments",
            post(issues::add_attachment),
            Gate::tenant_write(),
            RouteDoc::new(
                "issues",
                "add_issue_attachment",
                "Upload an attachment to an issue",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/attachments/{attachment_id}",
            get(issues::get_attachment),
            Gate::tenant_read(),
            RouteDoc::new(
                "issues",
                "get_issue_attachment",
                "Download an issue attachment",
            ),
        )
        .route(
            "/api/tenants/{tenant}/issues/{issue_key}/attachments/{attachment_id}",
            delete(issues::delete_attachment),
            Gate::tenant_human_write(),
            RouteDoc::new(
                "issues",
                "delete_issue_attachment",
                "Delete an issue attachment",
            ),
        )
        // Escalations
        .route(
            "/api/tenants/{tenant}/escalations",
            get(escalations::list_escalations),
            Gate::tenant_read(),
            RouteDoc::new("escalations", "list_escalations", "List cross-department escalations"),
        )
        .route(
            "/api/tenants/{tenant}/escalations",
            post(escalations::create_escalation),
            Gate::tenant_human_write(),
            RouteDoc::new("escalations", "create_escalation", "Create an escalation ticket"),
        )
        .route(
            "/api/tenants/{tenant}/escalations/{id}",
            get(escalations::get_escalation),
            Gate::tenant_read(),
            RouteDoc::new("escalations", "get_escalation", "Get escalation detail"),
        )
        .route(
            "/api/tenants/{tenant}/escalations/{id}",
            patch(escalations::update_escalation),
            Gate::tenant_human_write(),
            RouteDoc::new("escalations", "update_escalation", "Update an escalation ticket"),
        )
        .route(
            "/api/tenants/{tenant}/escalations/{id}/comments",
            post(escalations::add_comment),
            Gate::tenant_human_write(),
            RouteDoc::new(
                "escalations",
                "add_escalation_comment",
                "Post a comment on an escalation",
            ),
        )
        .route(
            "/api/tenants/{tenant}/escalations/{id}/attachments",
            post(escalations::add_attachment),
            Gate::tenant_human_write(),
            RouteDoc::new(
                "escalations",
                "add_escalation_attachment",
                "Attach a file to an escalation",
            ),
        )
        .route(
            "/api/tenants/{tenant}/escalations/{id}/resolve",
            post(escalations::resolve_escalation),
            Gate::tenant_human_write(),
            RouteDoc::new("escalations", "resolve_escalation", "Resolve an escalation ticket"),
        )
        // CRM
        .route(
            "/api/tenants/{tenant}/crm/opportunities",
            get(crm::list_opportunities),
            Gate::tenant_read(),
            RouteDoc::new("crm", "list_opportunities", "List CRM sales opportunities"),
        )
        .route(
            "/api/tenants/{tenant}/crm/opportunities",
            post(crm::create_opportunity),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "create_opportunity", "Create a CRM sales opportunity"),
        )
        .route(
            "/api/tenants/{tenant}/crm/opportunities/{id}",
            get(crm::get_opportunity),
            Gate::tenant_read(),
            RouteDoc::new("crm", "get_opportunity", "Get one CRM sales opportunity"),
        )
        .route(
            "/api/tenants/{tenant}/crm/opportunities/{id}",
            patch(crm::update_opportunity),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "update_opportunity", "Update a CRM sales opportunity"),
        )
        .route(
            "/api/tenants/{tenant}/crm/forecast",
            get(crm::pipeline_forecast),
            Gate::tenant_read(),
            RouteDoc::new("crm", "get_crm_forecast", "Get weighted CRM sales pipeline forecast"),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/activities",
            get(crm::list_customer_activities),
            Gate::tenant_read(),
            RouteDoc::new(
                "crm",
                "list_customer_activities",
                "List CRM activities for a customer",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/activities",
            post(crm::create_customer_activity),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new(
                "crm",
                "create_customer_activity",
                "Log a CRM call, email, meeting, or note",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/activities/{id}",
            patch(crm::update_activity),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "update_crm_activity", "Update a CRM activity or follow-up"),
        )
        .route(
            "/api/tenants/{tenant}/crm/follow-ups",
            get(crm::list_follow_ups),
            Gate::tenant_read(),
            RouteDoc::new("crm", "list_crm_follow_ups", "List CRM follow-up reminders"),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/owner",
            get(crm::get_customer_owner),
            Gate::tenant_read(),
            RouteDoc::new("crm", "get_customer_owner", "Get customer account owner"),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/owner",
            patch(crm::assign_customer_owner),
            Gate::tenant_human_any(crm::PERMS_CUSTOMER_ADMIN),
            RouteDoc::new("crm", "assign_customer_owner", "Assign a customer account owner"),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/ship-to",
            get(crm::list_customer_ship_to),
            Gate::tenant_read(),
            RouteDoc::new(
                "crm",
                "list_customer_ship_to",
                "List customer ship-to locations",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/ship-to",
            post(crm::create_customer_ship_to),
            Gate::tenant_human_any(crm::PERMS_CUSTOMER_ADMIN),
            RouteDoc::new(
                "crm",
                "create_customer_ship_to",
                "Create a customer ship-to location",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/ship-to/{loc_id}",
            put(crm::update_customer_ship_to),
            Gate::tenant_human_any(crm::PERMS_CUSTOMER_ADMIN),
            RouteDoc::new(
                "crm",
                "update_customer_ship_to",
                "Update a customer ship-to location",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/customers/{id}/ship-to/{loc_id}",
            delete(crm::delete_customer_ship_to),
            Gate::tenant_human_any(crm::PERMS_CUSTOMER_ADMIN),
            RouteDoc::new(
                "crm",
                "delete_customer_ship_to",
                "Delete a customer ship-to location",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/blanket-orders",
            get(crm::list_blanket_orders),
            Gate::tenant_read(),
            RouteDoc::new("crm", "list_blanket_orders", "List CRM blanket purchase orders"),
        )
        .route(
            "/api/tenants/{tenant}/crm/blanket-orders",
            post(crm::create_blanket_order),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "create_blanket_order", "Create a CRM blanket purchase order"),
        )
        .route(
            "/api/tenants/{tenant}/crm/blanket-orders/{id}",
            get(crm::get_blanket_order),
            Gate::tenant_read(),
            RouteDoc::new("crm", "get_blanket_order", "Get one CRM blanket purchase order"),
        )
        .route(
            "/api/tenants/{tenant}/crm/blanket-orders/{id}/releases",
            post(crm::create_blanket_release),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new(
                "crm",
                "create_blanket_release",
                "Release a sales order against a blanket order",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/quotes/{id}/revisions",
            get(crm::get_quote_revisions),
            Gate::tenant_read(),
            RouteDoc::new("crm", "get_quote_revisions", "Get quote revision chain"),
        )
        .route(
            "/api/tenants/{tenant}/crm/quotes/{id}/revise",
            post(crm::revise_quote),
            Gate::tenant_human_any(crm::PERMS_QUOTE_REVISE),
            RouteDoc::new("crm", "revise_quote", "Create a new revision of a quote"),
        )
        .route(
            "/api/tenants/{tenant}/crm/quotes/{id}/send",
            post(crm::send_quote),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "send_quote", "Mark a quote revision as sent"),
        )
        .route(
            "/api/tenants/{tenant}/crm/quotes/{id}/accept",
            post(crm::accept_quote),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "accept_quote", "Mark a quote revision as accepted"),
        )
        .route(
            "/api/tenants/{tenant}/crm/quotes/{id}/expire",
            post(crm::expire_quote),
            Gate::tenant_human_any(crm::PERMS_SALES_WRITE),
            RouteDoc::new("crm", "expire_quote", "Mark a quote revision as expired"),
        )
        .route(
            "/api/tenants/{tenant}/crm/rmas",
            get(crm::list_rmas),
            Gate::tenant_read(),
            RouteDoc::new("crm", "list_rmas", "List customer return authorizations"),
        )
        .route(
            "/api/tenants/{tenant}/crm/rmas",
            post(crm::create_rma),
            Gate::tenant_human_any(crm::PERMS_RMA_CREATE),
            RouteDoc::new("crm", "create_rma", "Authorize a customer return (RMA)"),
        )
        .route(
            "/api/tenants/{tenant}/crm/rmas/{id}",
            get(crm::get_rma),
            Gate::tenant_read(),
            RouteDoc::new("crm", "get_rma", "Get one customer return authorization"),
        )
        .route(
            "/api/tenants/{tenant}/crm/rmas/{id}/receive",
            post(crm::receive_rma),
            Gate::tenant_human_any(crm::PERMS_RMA_RECEIVE),
            RouteDoc::new(
                "crm",
                "receive_rma",
                "Receive returned stock for an RMA into inventory",
            ),
        )
        .route(
            "/api/tenants/{tenant}/crm/rmas/{id}/credit-memo",
            post(crm::issue_rma_credit_memo),
            Gate::tenant_human_any(crm::PERMS_RMA_CREDIT),
            RouteDoc::new(
                "crm",
                "issue_rma_credit_memo",
                "Post an AR credit memo journal entry for an RMA",
            ),
        )
        // Master Data, Chart of Accounts & Document Sequences
        .route(
            "/api/tenants/{tenant}/master/accounts",
            get(master::list_accounts),
            Gate::tenant_read(),
            RouteDoc::new("master", "list_accounts", "List Chart of Accounts entries"),
        )
        .route(
            "/api/tenants/{tenant}/master/accounts",
            post(master::upsert_account),
            Gate::tenant_human_any(bomcad_master::FINANCE_MASTER_PERMS),
            RouteDoc::new("master", "upsert_account", "Create or update a Chart of Accounts entry"),
        )
        .route(
            "/api/tenants/{tenant}/master/accounts/apply-template",
            post(master::apply_coa_template),
            Gate::tenant_human_any(bomcad_master::FINANCE_MASTER_PERMS),
            RouteDoc::new(
                "master",
                "apply_coa_template",
                "Seed an industry Chart of Accounts template",
            ),
        )
        .route(
            "/api/tenants/{tenant}/master/accounts/{code}",
            get(master::get_account),
            Gate::tenant_read(),
            RouteDoc::new("master", "get_account", "Get one Chart of Accounts entry"),
        )
        .route(
            "/api/tenants/{tenant}/master/accounts/{code}",
            put(master::put_account),
            Gate::tenant_human_any(bomcad_master::FINANCE_MASTER_PERMS),
            RouteDoc::new("master", "put_account", "Update a Chart of Accounts entry"),
        )
        .route(
            "/api/tenants/{tenant}/master/accounts/{code}",
            delete(master::deactivate_account),
            Gate::tenant_human_any(bomcad_master::FINANCE_MASTER_PERMS),
            RouteDoc::new(
                "master",
                "deactivate_account",
                "Deactivate an unused Chart of Accounts entry",
            ),
        )
        .route(
            "/api/tenants/{tenant}/master/sequences/next",
            post(master::next_sequence_number),
            Gate::tenant_human_any(bomcad_master::MASTER_ANY_WRITE_PERMS),
            RouteDoc::new(
                "master",
                "next_sequence_number",
                "Allocate the next sequential document number",
            ),
        )
        .route(
            "/api/tenants/{tenant}/master/items/{id}/where-used",
            get(master::get_item_where_used),
            Gate::tenant_read(),
            RouteDoc::new(
                "master",
                "get_item_where_used",
                "Multi-level reverse-BOM where-used explosion for an item",
            ),
        )
        .route(
            "/api/tenants/{tenant}/master/{kind}",
            get(master::list_entities),
            Gate::tenant_read(),
            RouteDoc::new("master", "list_master_entities", "List master data entities"),
        )
        .route(
            "/api/tenants/{tenant}/master/{kind}",
            post(master::create_entity),
            Gate::tenant_human_any(bomcad_master::MASTER_ANY_WRITE_PERMS),
            RouteDoc::new("master", "create_master_entity", "Create a master data entity"),
        )
        .route(
            "/api/tenants/{tenant}/master/{kind}/{id}",
            get(master::get_entity),
            Gate::tenant_read(),
            RouteDoc::new("master", "get_master_entity", "Get one master data entity"),
        )
        .route(
            "/api/tenants/{tenant}/master/{kind}/{id}",
            put(master::update_entity),
            Gate::tenant_human_any(bomcad_master::MASTER_ANY_WRITE_PERMS),
            RouteDoc::new(
                "master",
                "update_master_entity",
                "Update a master data entity with CAS version check",
            ),
        )
        .route(
            "/api/tenants/{tenant}/master/{kind}/{id}",
            delete(master::archive_entity),
            Gate::tenant_human_any(bomcad_master::MASTER_ANY_WRITE_PERMS),
            RouteDoc::new(
                "master",
                "archive_master_entity",
                "Archive a master data entity with CAS version check",
            ),
        )
        .route(
            "/api/tenants/{tenant}/master/{kind}/{id}/restore",
            post(master::restore_entity),
            Gate::tenant_human_any(bomcad_master::MASTER_ANY_WRITE_PERMS),
            RouteDoc::new("master", "restore_master_entity", "Restore an archived master entity"),
        )
        // Data Migrations (QuickBooks, PcMars, SAP LTMC)
        .route(
            "/api/tenants/{tenant}/migrations/quickbooks",
            post(migrations::post_quickbooks),
            Gate::tenant_human_any(bomcad_integrations::migrate::MIGRATION_WRITE_PERMS),
            RouteDoc::new(
                "migrations",
                "migrate_quickbooks",
                "Dry-run or commit a QuickBooks IIF, CSV, QBO JSON, or ZIP migration",
            ),
        )
        .route(
            "/api/tenants/{tenant}/migrations/pcmars",
            post(migrations::post_pcmars),
            Gate::tenant_human_any(bomcad_integrations::migrate::MIGRATION_WRITE_PERMS),
            RouteDoc::new(
                "migrations",
                "migrate_pcmars",
                "Dry-run or commit a PcMars farm CSV migration",
            ),
        )
        .route(
            "/api/tenants/{tenant}/migrations/sap",
            post(migrations::post_sap),
            Gate::tenant_human_any(bomcad_integrations::migrate::MIGRATION_WRITE_PERMS),
            RouteDoc::new(
                "migrations",
                "migrate_sap",
                "Dry-run or commit an SAP S/4HANA LTMC or Business One cutover migration",
            ),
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
