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

use crate::caller::{Access, RouteGate};
use crate::envelope::ApiError;
use crate::schema::{
    ContractInput, ContractReply, HandlerContract, InputContract, QueryParamSpec,
    RequestBodyContract, SchemaRegistry,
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
    request_body: &mut Option<RequestBodyContract>,
    query_params: &mut Vec<QueryParamSpec>,
) {
    match input {
        Some(InputContract::Body(body)) => *request_body = Some(body),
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
                if crate::idempotency::is_mutating_method(&parts.method)
                    && let Some((db, actor_id)) = G::idempotency_scope(&ctx)
                {
                    let key = match crate::idempotency::extract_idempotency_key(&parts.headers) {
                        Ok(k) => k,
                        Err(err) => return err.into_response(),
                    };
                    if let Some(key) = key {
                        let req = Request::from_parts(parts, body);
                        return crate::idempotency::run_idempotent(
                            db,
                            actor_id,
                            key,
                            req,
                            move |rebuilt_req| handler.invoke(ctx, app, rebuilt_req),
                        )
                        .await;
                    }
                }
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

        router.with_state(app)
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

async fn method_not_allowed_handler() -> Response {
    ApiError::method_not_allowed().into_response()
}
