//! Wave 1 & Wave 2 fail-closed multi-tenant `/api/v2/*` HTTP control plane.

pub mod analyzers_routes;
pub mod auth_routes;
pub mod cad_routes;
pub mod crm_routes;
pub mod docs_routes;
pub mod escalations_routes;
pub mod finance_routes;
pub mod hana_routes;
pub mod health;
pub mod integrations_routes;
pub mod master_routes;
pub mod middleware;
pub mod migrations_routes;
pub mod mrp_routes;
pub mod odata_routes;
pub mod ops_routes;
pub mod proposals_routes;
pub mod quality_routes;
pub mod sales_workbench_routes;
pub mod state;
pub mod tenants_routes;

use std::sync::Arc;

use axum::Router;
use axum::middleware as axum_middleware;
use axum::routing::{delete, get, post, put};

pub use middleware::{
    ApiV2Err, ApiV2Result, AuthenticatedUser, authenticate_for_tenant, authenticate_user,
    authorized_tenant_slugs, confine_host_path, created_v2, map_erp_err_v2, ok_v2,
    v2_cors_middleware,
};
pub use state::{DEFAULT_V2_PORT, ENV_CORS_ORIGINS, ENV_LOOPBACK_TOKEN, V2State};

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
        .route(
            "/tenants/seed-sample",
            post(tenants_routes::seed_sample_tenant),
        )
        .route("/tenants/{tenant}", get(tenants_routes::get_tenant))
        .route(
            "/tenants/{tenant}/overview",
            get(tenants_routes::get_tenant_overview),
        )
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
        .route(
            "/tenants/{tenant}/master/items/{id}/where-used",
            get(master_routes::get_item_where_used),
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
        // Wave 2 Finance, Books Op-Bridge & CPA Accountant Exports
        .route(
            "/tenants/{tenant}/finance/trial-balance",
            get(finance_routes::get_trial_balance),
        )
        .route(
            "/tenants/{tenant}/finance/statements",
            get(finance_routes::get_financial_statements),
        )
        .route(
            "/tenants/{tenant}/finance/dimension-pnl",
            get(finance_routes::get_dimension_pnl),
        )
        .route(
            "/tenants/{tenant}/finance/consolidation",
            post(finance_routes::post_finance_consolidation),
        )
        .route(
            "/tenants/{tenant}/finance/journal",
            get(finance_routes::get_finance_journal).post(finance_routes::post_journal),
        )
        .route(
            "/tenants/{tenant}/finance/journal/{id}/reverse",
            post(finance_routes::post_reverse_journal),
        )
        .route(
            "/tenants/{tenant}/finance/periods/{period}/close",
            post(finance_routes::post_close_period),
        )
        .route(
            "/tenants/{tenant}/finance/periods/{period}/reopen",
            post(finance_routes::post_reopen_period),
        )
        .route(
            "/tenants/{tenant}/finance/1099-summary",
            get(finance_routes::get_1099_summary),
        )
        .route(
            "/tenants/{tenant}/books/op/{op}",
            post(finance_routes::post_books_op),
        )
        .route(
            "/tenants/{tenant}/exports/accountant/download",
            get(finance_routes::download_accountant_zip),
        )
        .route(
            "/tenants/{tenant}/exports/accountant/adjustments",
            post(finance_routes::post_cpa_adjustments),
        )
        // Wave 2 Live Multi-Plant MRP II (MD04, MD07, Forked What-If, Planned Order Conversion)
        .route(
            "/tenants/{tenant}/mrp/md04",
            get(mrp_routes::get_mrp_md04),
        )
        .route(
            "/tenants/{tenant}/mrp/md07",
            get(mrp_routes::get_mrp_md07),
        )
        .route(
            "/tenants/{tenant}/mrp/what-if",
            post(mrp_routes::post_mrp_what_if),
        )
        .route(
            "/tenants/{tenant}/mrp/planned-orders/{id}/convert",
            post(mrp_routes::post_convert_planned_order),
        )
        // Wave 2 Stock Ledger, Bar Remnants, Landed Cost, MES Clocking, Scrap/Remake, Costing & Quote Matrix
        .route(
            "/tenants/{tenant}/ledger/stock",
            get(ops_routes::get_ledger_stock),
        )
        .route(
            "/tenants/{tenant}/ledger/movements",
            get(ops_routes::get_ledger_movements).post(ops_routes::post_ledger_movement),
        )
        .route(
            "/tenants/{tenant}/ledger/reconcile",
            get(ops_routes::get_ledger_reconcile),
        )
        .route(
            "/tenants/{tenant}/ledger/remnants",
            get(ops_routes::get_ledger_remnants),
        )
        .route(
            "/tenants/{tenant}/ledger/remnants/receive",
            post(ops_routes::post_receive_remnant),
        )
        .route(
            "/tenants/{tenant}/ledger/remnants/cut",
            post(ops_routes::post_cut_remnant),
        )
        .route(
            "/tenants/{tenant}/procure/landed-cost",
            post(ops_routes::post_procure_landed_cost),
        )
        .route(
            "/tenants/{tenant}/mes/clock",
            post(ops_routes::post_mes_clock),
        )
        .route(
            "/tenants/{tenant}/ops/scrap-remake",
            post(ops_routes::post_ops_scrap_remake),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/costing",
            get(ops_routes::get_work_order_costing),
        )
        .route(
            "/tenants/{tenant}/ops/work-orders/{id}/components",
            put(ops_routes::put_work_order_components),
        )
        .route(
            "/tenants/{tenant}/sales/quote-matrix",
            post(ops_routes::post_sales_quote_matrix),
        )
        // Plant Maintenance Breakdowns (persistent TenantDb + APS + SSE)
        .route(
            "/tenants/{tenant}/maintenance/breakdowns",
            get(ops_routes::get_maintenance_breakdowns).post(ops_routes::post_report_breakdown),
        )
        .route(
            "/tenants/{tenant}/maintenance/breakdowns/{id}/resolve",
            post(ops_routes::post_resolve_breakdown),
        )
        // Wave 2 White-Label PDF & Honest Compliance Packet Generators
        .route(
            "/tenants/{tenant}/docs/quote",
            post(docs_routes::post_docs_quote),
        )
        .route(
            "/tenants/{tenant}/docs/invoice",
            post(docs_routes::post_docs_invoice),
        )
        .route(
            "/tenants/{tenant}/docs/traveler",
            post(docs_routes::post_docs_traveler),
        )
        .route(
            "/tenants/{tenant}/docs/check",
            post(docs_routes::post_docs_check),
        )
        .route(
            "/tenants/{tenant}/docs/fai",
            post(docs_routes::post_docs_fai),
        )
        .route(
            "/tenants/{tenant}/docs/coc",
            post(docs_routes::post_docs_coc),
        )
        .route(
            "/tenants/{tenant}/docs/cert-packet",
            post(docs_routes::post_docs_cert_packet),
        )
        // Wave 2 CAD Bridge, CNC Analysis, NC Toolpath Analysis & Subtractive Compare-ECO
        .route(
            "/tenants/{tenant}/cad/sync",
            post(cad_routes::post_cad_sync),
        )
        .route(
            "/tenants/{tenant}/cad/cnc-analyze",
            post(cad_routes::post_cad_cnc_analyze),
        )
        .route(
            "/tenants/{tenant}/cad/nc-analyze",
            post(cad_routes::post_cad_nc_analyze),
        )
        .route(
            "/tenants/{tenant}/cad/compare-eco",
            post(cad_routes::post_cad_compare_eco),
        )
        // Wave 3 ProposalBus, Deterministic Analyzers, External Integrations & Migrations
        .merge(proposals_routes::router())
        .merge(analyzers_routes::router())
        .merge(integrations_routes::router())
        .merge(migrations_routes::router())
        .merge(hana_routes::router())
        // Wave 0 pre-mounted extension hooks for conflict-free Wave 2 route development (R11)
        .merge(quality_routes::router())
        .merge(auth_routes::members_router())
        .merge(sales_workbench_routes::sales_workbench_router())
        .merge(escalations_routes::router())
        .merge(crm_routes::router())
        .merge(finance_routes::extra_router())
        .merge(mrp_routes::extra_router())
        .merge(ops_routes::extra_router())
        .merge(cad_routes::extra_router())
        .merge(docs_routes::extra_router())
        // Wave 2 Authenticated Live CQRS SAP S/4HANA OData v4 Bridge
        .with_state(state.clone())
        .nest(
            "/tenants/{tenant}/odata",
            odata_routes::tenant_odata_router(state.clone()),
        )
        .fallback(middleware::v2_not_found_handler)
        .method_not_allowed_fallback(middleware::v2_method_not_allowed_handler)
        .layer(axum_middleware::from_fn_with_state(
            state,
            middleware::v2_cors_middleware,
        ))
}

/// Builds the standalone `/api/v2/*` Axum [`Router`] with strict CORS and canonical JSON envelopes.
pub fn v2_router(state: Arc<V2State>) -> Router {
    Router::new().nest("/api/v2", v2_nested_router(state))
}
