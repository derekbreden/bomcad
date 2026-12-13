//! Wave 1 (`S1-PLATFORM`) fail-closed multi-tenant `/api/v2/*` HTTP control plane.

pub mod auth_routes;
pub mod health;
pub mod master_routes;
pub mod middleware;
pub mod state;
pub mod tenants_routes;

use std::sync::Arc;

use axum::Router;
use axum::middleware as axum_middleware;
use axum::routing::{delete, get, post};

pub use middleware::{
    ApiV2Err, ApiV2Result, AuthenticatedUser, authenticate_for_tenant, authenticate_user,
    authorized_tenant_slugs, created_v2, map_erp_err_v2, ok_v2, v2_cors_middleware,
};
pub use state::{DEFAULT_V2_PORT, ENV_CORS_ORIGINS, V2State};

/// Builds the inner `/api/v2/*` router with relative paths, strict exact-match CORS middleware,
/// and canonical JSON 404/405 fallbacks (intended for `.nest("/api/v2", ...)`).
pub fn v2_nested_router(state: Arc<V2State>) -> Router {
    Router::new()
        // Public minimal O(1) liveness
        .route("/health", get(health::get_health))
        // Authentication, sessions, loopback-exchange & scoped tokens
        .route("/auth/register", post(auth_routes::auth_register))
        .route("/auth/login", post(auth_routes::auth_login))
        .route(
            "/auth/loopback-exchange",
            post(auth_routes::auth_loopback_exchange),
        )
        .route("/auth/logout", post(auth_routes::auth_logout))
        .route("/auth/me", get(auth_routes::auth_me))
        .route(
            "/auth/tokens",
            get(auth_routes::auth_list_tokens).post(auth_routes::auth_create_token),
        )
        .route(
            "/auth/tokens/{token_id}",
            delete(auth_routes::auth_revoke_token),
        )
        // Multi-tenant lifecycle, O(1) health, backup & SSE stream
        .route(
            "/tenants",
            get(tenants_routes::list_tenants).post(tenants_routes::create_tenant),
        )
        .route("/tenants/{tenant}", get(tenants_routes::get_tenant))
        .route(
            "/tenants/{tenant}/backup",
            get(tenants_routes::download_tenant_backup),
        )
        .route(
            "/tenants/{tenant}/stream",
            get(tenants_routes::stream_tenant_events),
        )
        // Chart of Accounts & auto-numbering sequences (static segments precede `{kind}`)
        .route(
            "/tenants/{tenant}/master/accounts",
            get(master_routes::list_accounts).post(master_routes::upsert_account),
        )
        .route(
            "/tenants/{tenant}/master/accounts/apply-template",
            post(master_routes::apply_coa_template),
        )
        .route(
            "/tenants/{tenant}/master/accounts/{code}",
            get(master_routes::get_account)
                .put(master_routes::put_account)
                .delete(master_routes::deactivate_account),
        )
        .route(
            "/tenants/{tenant}/master/sequences/next",
            post(master_routes::next_sequence_number),
        )
        // Unified 21-entity transactional CRUD
        .route(
            "/tenants/{tenant}/master/{kind}",
            get(master_routes::list_master_entities).post(master_routes::create_master_entity),
        )
        .route(
            "/tenants/{tenant}/master/{kind}/{id}",
            get(master_routes::get_master_entity)
                .put(master_routes::update_master_entity)
                .delete(master_routes::archive_master_entity),
        )
        .route(
            "/tenants/{tenant}/master/{kind}/{id}/restore",
            post(master_routes::restore_master_entity),
        )
        .fallback(middleware::v2_not_found_handler)
        .method_not_allowed_fallback(middleware::v2_method_not_allowed_handler)
        .layer(axum_middleware::from_fn_with_state(
            state.clone(),
            middleware::v2_cors_middleware,
        ))
        .with_state(state)
}

/// Builds the standalone `/api/v2/*` Axum [`Router`] with strict CORS and canonical JSON envelopes.
pub fn v2_router(state: Arc<V2State>) -> Router {
    Router::new().nest("/api/v2", v2_nested_router(state))
}
