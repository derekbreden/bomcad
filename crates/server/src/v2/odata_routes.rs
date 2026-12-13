//! Authenticated per-tenant Live CQRS SAP S/4HANA OData v4 bridge mounted under
//! `/api/v2/tenants/{tenant}/odata/*`.
//!
//! Wraps [`bomcad_wire::live_odata_router`] backed by [`bomcad_wire::TenantDbODataProvider`]
//! inside a fail-closed authentication + RBAC middleware layer:
//! - Missing/invalid credentials fail closed with `HTTP 401 UNAUTHORIZED`.
//! - Cross-tenant access fails closed with `HTTP 403 FORBIDDEN`.
//! - `Role::Agent` tokens are read-only (`GET` allowed; `POST A_SalesOrder` rejected with `403`).
//! - Supports BOTH full SAP OData paths (`/api/v2/tenants/{tenant}/odata/sap/opu/odata4/bomcad/...`)
//!   AND clean short aliases (`/api/v2/tenants/{tenant}/odata/API_SALES_ORDER_SRV/A_SalesOrder`,
//!   `/api/v2/tenants/{tenant}/odata/$metadata`).

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{Method, Request, Uri};
use axum::middleware::{self as axum_middleware, Next};
use axum::response::{IntoResponse, Response};
use bomcad_erp_core::Permission;
use bomcad_wire::{
    CreateSalesOrderRequest, LiveODataProvider, MaterialBomEntity, MaterialDocumentHeaderEntity,
    ODATA_BASE_PATH, ProductEntity, PurchaseOrderEntity, SalesOrderEntity, TenantDbODataProvider,
    WireError, WireResult, live_odata_router,
};
use serde::Deserialize;

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, authenticate_for_tenant, map_erp_err_v2, v2_not_found_handler,
};
use crate::v2::state::V2State;

tokio::task_local! {
    static ACTIVE_ODATA_PROVIDER: Arc<TenantDbODataProvider>;
}

/// Request-scoped [`LiveODataProvider`] adapter delegating to the authenticated tenant's
/// [`TenantDbODataProvider`] bound in [`ACTIVE_ODATA_PROVIDER`].
struct TaskLocalODataProvider;

impl TaskLocalODataProvider {
    fn with_provider<T>(
        f: impl FnOnce(&TenantDbODataProvider) -> WireResult<T>,
    ) -> WireResult<T> {
        ACTIVE_ODATA_PROVIDER
            .try_with(|provider| f(provider.as_ref()))
            .map_err(|_| {
                WireError::ODataValidation(
                    "tenant OData provider missing from authenticated request context".to_string(),
                )
            })?
    }
}

impl LiveODataProvider for TaskLocalODataProvider {
    fn list_products(&self) -> WireResult<Vec<ProductEntity>> {
        Self::with_provider(|p| p.list_products())
    }

    fn list_boms(&self) -> WireResult<Vec<MaterialBomEntity>> {
        Self::with_provider(|p| p.list_boms())
    }

    fn list_sales_orders(&self) -> WireResult<Vec<SalesOrderEntity>> {
        Self::with_provider(|p| p.list_sales_orders())
    }

    fn create_sales_order(&self, req: CreateSalesOrderRequest) -> WireResult<SalesOrderEntity> {
        Self::with_provider(|p| p.create_sales_order(req))
    }

    fn list_purchase_orders(&self) -> WireResult<Vec<PurchaseOrderEntity>> {
        Self::with_provider(|p| p.list_purchase_orders())
    }

    fn list_material_documents(&self) -> WireResult<Vec<MaterialDocumentHeaderEntity>> {
        Self::with_provider(|p| p.list_material_documents())
    }
}

#[derive(Debug, Deserialize)]
struct TenantPathParam {
    tenant: String,
}

fn rewrite_short_odata_uri(req: &mut Request<Body>) -> Result<(), ApiV2Err> {
    let path = req.uri().path();
    if path == ODATA_BASE_PATH || path.starts_with(&format!("{ODATA_BASE_PATH}/")) {
        return Ok(());
    }
    let suffix = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let new_path_and_query = match req.uri().query() {
        Some(q) if !q.is_empty() => format!("{ODATA_BASE_PATH}{suffix}?{q}"),
        _ => format!("{ODATA_BASE_PATH}{suffix}"),
    };
    let new_uri: Uri = new_path_and_query
        .parse()
        .map_err(|_| ApiV2Err::validation("malformed OData request URI"))?;
    *req.uri_mut() = new_uri;
    Ok(())
}

async fn odata_tenant_auth_middleware(
    State(state): State<Arc<V2State>>,
    AxumPath(TenantPathParam { tenant }): AxumPath<TenantPathParam>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let principal = match authenticate_for_tenant(&state, req.headers(), &tenant) {
        Ok(p) => p,
        Err(err) => return err.into_response(),
    };

    let db = match state.open_tenant_for_master(&tenant) {
        Ok(d) => d,
        Err(err) => return map_erp_err_v2(err).into_response(),
    };

    let company = match resolve_company_code(&db, &principal, None) {
        Ok(c) => c,
        Err(err) => return err.into_response(),
    };

    let is_write = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if is_write {
        if let Err(err) = enforce_tenant_write(&principal, &company, None, Permission::WriteDraft) {
            return err.into_response();
        }
    } else if let Err(err) = enforce_tenant_read(&principal, &company) {
        return err.into_response();
    }

    // Clear outer nested `UrlParams` extension (`{tenant}`) so single-capture `AxumPath<String>`
    // handlers inside `live_odata_router` (`/{segment}`) receive exactly 1 path parameter.
    let (mut parts, body) = req.into_parts();
    parts.extensions.clear();
    let mut clean_req = Request::from_parts(parts, body);

    if let Err(err) = rewrite_short_odata_uri(&mut clean_req) {
        return err.into_response();
    }

    let mut provider = match TenantDbODataProvider::new(db) {
        Ok(p) => p.with_actor(principal.actor.id.clone(), "v2-odata"),
        Err(err) => {
            return ApiV2Err::internal(format!("initializing tenant OData provider: {err}"))
                .into_response();
        }
    };
    if principal.actor.allowed_companies.len() == 1 {
        provider = provider.with_company(principal.actor.allowed_companies[0].clone());
    }
    if principal.actor.allowed_plants.len() == 1 {
        provider = provider.with_default_plant(principal.actor.allowed_plants[0].clone());
    }

    let provider = Arc::new(provider);
    ACTIVE_ODATA_PROVIDER
        .scope(provider, next.run(clean_req))
        .await
}

/// Builds the authenticated, tenant-scoped live OData v4 router ready to be mounted via
/// `.nest("/tenants/{tenant}/odata", odata_routes::tenant_odata_router(state.clone()))`.
pub fn tenant_odata_router(state: Arc<V2State>) -> Router {
    live_odata_router(Arc::new(TaskLocalODataProvider))
        .fallback(v2_not_found_handler)
        .layer(axum_middleware::from_fn_with_state(
            state,
            odata_tenant_auth_middleware,
        ))
}
