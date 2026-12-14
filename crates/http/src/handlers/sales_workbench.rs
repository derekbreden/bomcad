use std::collections::BTreeMap;

use axum::http::StatusCode;
use bomcad_auth::AuthMode;
use bomcad_copilots::CopilotSalesWorkbenchHooks;
use bomcad_sales::workbench::{
    self, AddSalesOrderNoteRequest, CompanyQuery, OverrideSalesOrderLinePlantRequest,
    PatchSalesOrderNoteRequest, PriceLookupRequest, ReconfigureSalesOrderLineRequest,
    RequestPricingApprovalRequest, ResolveSalesOrderNoteRequest, SalesAtpRequest,
    SalesEscalationsQuery, SplitSalesOrderLineRequest, StageRescueStoRequest,
    SwapSalesOrderLineSkuRequest, UpdateSalesOrderBlocksRequest, UpsertPriceListRequest,
    WorkbenchCaller, WorkbenchError, WorkbenchMember,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiAccepted, ApiAcceptedResult, ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiOkOrAccepted,
    ApiOkOrAcceptedResult, ApiResult, JsonBody, OptionalJsonBody, PathParams, QueryParams,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct IdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct OrderLinePath {
    pub id: String,
    pub line_no: u32,
}

#[derive(Debug, Deserialize)]
pub struct OrderNotePath {
    pub id: String,
    pub note_id: String,
}

pub(crate) fn workbench_caller(ctx: &TenantContext) -> WorkbenchCaller<'_> {
    WorkbenchCaller {
        actor: ctx.actor(),
        display_name: ctx.display_name(),
        is_agent: ctx.is_agent(),
    }
}

fn workbench_members(ctx: &TenantContext) -> Vec<WorkbenchMember> {
    ctx.tenant_members()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            let is_local_owner = row.user.user_id.eq_ignore_ascii_case("local-owner")
                || row.user.email.eq_ignore_ascii_case("local@localhost");
            WorkbenchMember {
                user_id: row.user.user_id,
                email: row.user.email,
                display_name: row.user.display_name,
                roles: row.membership.roles,
                allowed_companies: row.membership.allowed_companies,
                is_active: row.user.is_active,
                is_local_owner,
            }
        })
        .collect()
}

pub(crate) fn map_workbench_err(err: WorkbenchError) -> ApiError {
    match err {
        WorkbenchError::Validation(msg) => ApiError::validation(msg),
        WorkbenchError::ValidationWithDetails { message, details } => ApiError::custom(
            StatusCode::UNPROCESSABLE_ENTITY,
            "VALIDATION_ERROR",
            message,
            Some(details),
        ),
        WorkbenchError::Forbidden(msg) => ApiError::forbidden("FORBIDDEN", msg),
        WorkbenchError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        WorkbenchError::Internal(msg) => ApiError::internal(msg),
        WorkbenchError::Erp(e) => e.into(),
    }
}

impl QuerySchema for CompanyQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![QueryParamSpec {
            name: "company",
            required: false,
            schema: String::schema(reg),
        }]
    }
}

impl QuerySchema for SalesEscalationsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "department",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "status",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "kind",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "include_closed",
                required: false,
                schema: bool::schema(reg),
            },
        ]
    }
}

impl ApiSchema for UpdateSalesOrderBlocksRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpdateSalesOrderBlocksRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("delivery_block", JsonValue::schema(r), false),
                ("billing_block", JsonValue::schema(r), false),
                ("credit_status", JsonValue::schema(r), false),
                ("reason", String::schema(r), false),
                ("department", String::schema(r), false),
                ("request_approval", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for RequestPricingApprovalRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RequestPricingApprovalRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("line_no", u32::schema(r), false),
                ("item_id", String::schema(r), false),
                ("approved_margin_pct", JsonValue::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SplitSalesOrderLineRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SplitSalesOrderLineRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("line_no", u32::schema(r), true),
                ("ship_now_qty", JsonValue::schema(r), true),
                ("backorder_requested_date", String::schema(r), false),
                ("split_to_new_order", bool::schema(r), false),
                ("notes", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SwapSalesOrderLineSkuRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SwapSalesOrderLineSkuRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("substitute_item_id", String::schema(r), true),
                ("unit_price", JsonValue::schema(r), false),
                ("description", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for OverrideSalesOrderLinePlantRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("OverrideSalesOrderLinePlantRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("fulfillment_plant_id", String::schema(r), true),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ReconfigureSalesOrderLineRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReconfigureSalesOrderLineRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("family_id", String::schema(r), false),
                ("selections", JsonValue::schema(r), false),
                ("options", JsonValue::schema(r), false),
                ("qty", JsonValue::schema(r), false),
                ("plant_id", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for AddSalesOrderNoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("AddSalesOrderNoteRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("department", String::schema(r), false),
                ("kind", String::schema(r), false),
                ("body", String::schema(r), true),
                ("status", String::schema(r), false),
                ("assignee", String::schema(r), false),
                ("priority", String::schema(r), false),
                ("linked_blocker_code", String::schema(r), false),
                ("workaround_summary", String::schema(r), false),
                ("proposal_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PatchSalesOrderNoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PatchSalesOrderNoteRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("status", String::schema(r), false),
                ("assignee", JsonValue::schema(r), false),
                ("priority", JsonValue::schema(r), false),
                ("workaround_summary", JsonValue::schema(r), false),
                ("linked_blocker_code", JsonValue::schema(r), false),
                ("department", JsonValue::schema(r), false),
                ("proposal_id", JsonValue::schema(r), false),
                ("body", String::schema(r), false),
                ("resolved", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ResolveSalesOrderNoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ResolveSalesOrderNoteRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("resolved", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for SalesAtpRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("SalesAtpRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("requested_plant", String::schema(r), false),
                ("qty_requested", JsonValue::schema(r), true),
                ("requested_date", String::schema(r), false),
                ("allow_split", bool::schema(r), false),
                ("allow_ctp", bool::schema(r), false),
                ("sales_order_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for StageRescueStoRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("StageRescueStoRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("from_plant", String::schema(r), true),
                ("to_plant", String::schema(r), true),
                ("part_id", String::schema(r), true),
                ("qty", JsonValue::schema(r), true),
                ("due_date", String::schema(r), false),
                ("sales_order_id", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for UpsertPriceListRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("UpsertPriceListRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("id", String::schema(r), true),
                ("name", String::schema(r), true),
                ("currency", String::schema(r), false),
                ("valid_from", String::schema(r), false),
                ("valid_to", String::schema(r), false),
                ("entries", JsonValue::schema(r), false),
                ("discount_rules", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for PriceLookupRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PriceLookupRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("customer_id", String::schema(r), false),
                ("part_id", String::schema(r), true),
                ("qty", JsonValue::schema(r), true),
                ("proposed_unit_price", JsonValue::schema(r), false),
                ("price_list_id", String::schema(r), false),
                ("as_of", String::schema(r), false),
            ])
        })
    }
}

pub async fn get_readiness_summary(
    ctx: TenantContext,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let members = workbench_members(&ctx);
    let data = workbench::get_sales_orders_readiness_summary(
        &ctx.db,
        &caller,
        query.company.as_deref(),
        members,
    )
    .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_order_diagnostics(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let members = workbench_members(&ctx);
    let diag = workbench::get_sales_order_diagnostics(
        &ctx.db,
        &caller,
        &path.id,
        query.company.as_deref(),
        members,
    )
    .map_err(map_workbench_err)?;
    let data = serde_json::to_value(diag)
        .map_err(|e| ApiError::internal(format!("serializing diagnostics: {e}")))?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_order_blocks(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    JsonBody(req): JsonBody<UpdateSalesOrderBlocksRequest>,
) -> ApiOkOrAcceptedResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let hooks = CopilotSalesWorkbenchHooks;
    let outcome = workbench::update_sales_order_blocks(
        &ctx.db,
        ctx.tenant(),
        &caller,
        &path.id,
        req,
        &hooks,
    )
    .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    if outcome.accepted_for_approval {
        Ok(ApiOkOrAccepted::accepted(outcome.payload).with_tenant(ctx.tenant()))
    } else {
        Ok(ApiOkOrAccepted::ok(outcome.payload).with_tenant(ctx.tenant()))
    }
}

pub async fn post_request_pricing_approval(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    OptionalJsonBody(req): OptionalJsonBody<RequestPricingApprovalRequest>,
) -> ApiAcceptedResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let hooks = CopilotSalesWorkbenchHooks;
    let outcome = workbench::request_pricing_approval(
        &ctx.db,
        ctx.tenant(),
        &caller,
        &path.id,
        req,
        &hooks,
    )
    .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiAccepted::new(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn post_split_line(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    JsonBody(req): JsonBody<SplitSalesOrderLineRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let members = workbench_members(&ctx);
    let outcome = workbench::split_sales_order_line(&ctx.db, &caller, &path.id, req, members)
        .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn post_swap_sku(
    ctx: TenantContext,
    PathParams(path): PathParams<OrderLinePath>,
    JsonBody(req): JsonBody<SwapSalesOrderLineSkuRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let members = workbench_members(&ctx);
    let outcome =
        workbench::swap_sales_order_line_sku(&ctx.db, &caller, &path.id, path.line_no, req, members)
            .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn patch_line_plant(
    ctx: TenantContext,
    PathParams(path): PathParams<OrderLinePath>,
    JsonBody(req): JsonBody<OverrideSalesOrderLinePlantRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let members = workbench_members(&ctx);
    let outcome = workbench::override_sales_order_line_plant(
        &ctx.db,
        &caller,
        &path.id,
        path.line_no,
        req,
        members,
    )
    .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn post_reconfigure_line(
    ctx: TenantContext,
    PathParams(path): PathParams<OrderLinePath>,
    JsonBody(req): JsonBody<ReconfigureSalesOrderLineRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let tenant_dir = ctx.tenant_dir()?;
    let members = workbench_members(&ctx);
    let outcome = workbench::reconfigure_sales_order_line(
        &ctx.db,
        ctx.tenant(),
        &tenant_dir,
        &caller,
        &path.id,
        path.line_no,
        req,
        members,
    )
    .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn post_order_note(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    JsonBody(req): JsonBody<AddSalesOrderNoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome = workbench::add_sales_order_note(&ctx.db, &caller, &path.id, req)
        .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiCreated::new(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn patch_order_note(
    ctx: TenantContext,
    PathParams(path): PathParams<OrderNotePath>,
    JsonBody(req): JsonBody<PatchSalesOrderNoteRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome =
        workbench::patch_sales_order_note(&ctx.db, &caller, &path.id, &path.note_id, req)
            .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn post_resolve_order_note(
    ctx: TenantContext,
    PathParams(path): PathParams<OrderNotePath>,
    OptionalJsonBody(req): OptionalJsonBody<ResolveSalesOrderNoteRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome =
        workbench::resolve_sales_order_note(&ctx.db, &caller, &path.id, &path.note_id, req)
            .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn get_escalations(
    ctx: TenantContext,
    QueryParams(query): QueryParams<SalesEscalationsQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data =
        workbench::list_sales_escalations(&ctx.db, &caller, query).map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

fn is_uuid_like(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn member_display_name_map(ctx: &TenantContext) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for row in ctx.tenant_members().unwrap_or_default() {
        let dn = row.user.display_name.trim();
        if !dn.is_empty() && !is_uuid_like(dn) {
            map.insert(row.user.user_id, dn.to_string());
        } else {
            let email = row.user.email.trim();
            if !email.is_empty() {
                map.insert(row.user.user_id, email.to_string());
            }
        }
    }
    if let AuthMode::LocalSingleOwner {
        owner_user_id,
        owner_display_name,
        ..
    } = ctx.app.auth().mode()
    {
        let dn = owner_display_name.trim();
        if !dn.is_empty() && !is_uuid_like(dn) {
            map.entry(owner_user_id.clone())
                .or_insert_with(|| dn.to_string());
        }
    }
    map
}

pub async fn get_customer_360(
    ctx: TenantContext,
    PathParams(path): PathParams<IdPath>,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let tenant_dir = ctx.tenant_dir()?;
    let hooks = CopilotSalesWorkbenchHooks;
    let member_names = member_display_name_map(&ctx);
    let data = workbench::customer_360::get_customer_360_with_members(
        &ctx.db,
        ctx.tenant(),
        &tenant_dir,
        &caller,
        &path.id,
        query.company.as_deref(),
        &hooks,
        &member_names,
    )
    .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_atp(
    ctx: TenantContext,
    JsonBody(req): JsonBody<SalesAtpRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::evaluate_sales_atp(&ctx.db, &caller, req).map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_stage_rescue_sto(
    ctx: TenantContext,
    JsonBody(req): JsonBody<StageRescueStoRequest>,
) -> ApiCreatedResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let hooks = CopilotSalesWorkbenchHooks;
    let outcome = workbench::stage_rescue_sto(&ctx.db, ctx.tenant(), &caller, req, &hooks)
        .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiCreated::new(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn get_price_lists(
    ctx: TenantContext,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::list_price_lists(&ctx.db, &caller, query.company.as_deref())
        .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_price_list(
    ctx: TenantContext,
    JsonBody(req): JsonBody<UpsertPriceListRequest>,
) -> ApiCreatedResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome =
        workbench::upsert_price_list(&ctx.db, &caller, req).map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiCreated::new(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn post_price_lookup(
    ctx: TenantContext,
    JsonBody(req): JsonBody<PriceLookupRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::lookup_price(&ctx.db, &caller, req).map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
    use axum::http::{Method, Request};
    use bomcad_erp_core::Role;
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::ServiceExt;

    use crate::routes::build_http_router;
    use crate::{ServerConfig, boot_local_workspace};

    async fn call_json(
        router: &axum::Router,
        method: Method,
        uri: &str,
        auth: &str,
        body: Option<JsonValue>,
    ) -> (StatusCode, JsonValue) {
        let builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(AUTHORIZATION, auth);
        let req = match body {
            Some(v) => builder
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(v.to_string()))
                .expect("build json request"),
            None => builder.body(Body::empty()).expect("build empty request"),
        };
        let resp = router.clone().oneshot(req).await.expect("router oneshot");
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("collect response")
            .to_bytes();
        let parsed: JsonValue = serde_json::from_slice(&bytes).expect("parse json response");
        (status, parsed)
    }

    #[tokio::test]
    async fn customer_360_handler_resolves_tenant_member_actor_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let booted = boot_local_workspace(&ServerConfig::local(dir.path(), 3495)).expect("boot");
        let owner_auth = format!("Bearer {}", booted.loopback_token);
        let app = booted.app;
        let router = build_http_router(app.clone());
        let auth = app.auth();

        let (st, created) = call_json(
            &router,
            Method::POST,
            "/api/tenants",
            &owner_auth,
            Some(json!({ "slug": "c360-names", "business_profile": "manufacturing" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let diane = auth
            .register_user("diane@c360.test", "Diane Accountant", "acct-pass-123")
            .expect("register accountant");
        auth.grant_membership(&diane.user_id, "c360-names", vec![Role::Accountant], vec![], vec![])
            .expect("grant accountant");
        let diane_tok = auth
            .mint_api_token(
                &diane.user_id,
                "c360-names",
                "diane-token",
                vec![Role::Accountant],
                vec![],
                vec![],
                None,
            )
            .expect("diane token");
        let diane_auth = format!("Bearer {}", diane_tok.raw_token);

        let shari = auth
            .register_user("shari@c360.test", "Shari Sales", "sales-pass-123")
            .expect("register sales rep");
        auth.grant_membership(&shari.user_id, "c360-names", vec![Role::SalesRep], vec![], vec![])
            .expect("grant sales rep");
        let shari_tok = auth
            .mint_api_token(
                &shari.user_id,
                "c360-names",
                "shari-token",
                vec![Role::SalesRep],
                vec![],
                vec![],
                None,
            )
            .expect("shari token");
        let shari_auth = format!("Bearer {}", shari_tok.raw_token);

        let (st, r) = call_json(
            &router,
            Method::POST,
            "/api/tenants/c360-names/master/companies",
            &owner_auth,
            Some(json!({
                "company_code": "US01",
                "legal_name": "Midwest Hydraulic Components Inc.",
                "business_profile": "enterprise_mfg",
                "country_iso2": "US",
                "base_currency": "USD"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");

        let (st, r) = call_json(
            &router,
            Method::POST,
            "/api/tenants/c360-names/master/plants",
            &owner_auth,
            Some(json!({
                "plant_id": "P100",
                "company": "US01",
                "name": "Milwaukee Plant",
                "country_iso2": "US",
                "timezone": "America/Chicago",
                "calendar_code": "US"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");

        let (st, r) = call_json(
            &router,
            Method::POST,
            "/api/tenants/c360-names/master/customers",
            &owner_auth,
            Some(json!({
                "id": "CUST-HTTP-360",
                "company": "US01",
                "code": "C360",
                "name": "Northstar Heavy Equipment",
                "billing_address": {
                    "street": "500 Commerce Dr",
                    "city": "Green Bay",
                    "state": "WI",
                    "postal_code": "54301",
                    "country_iso2": "US"
                },
                "shipping_address": {
                    "street": "880 Assembly Way",
                    "city": "Appleton",
                    "state": "WI",
                    "postal_code": "54911",
                    "country_iso2": "US"
                }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");

        let (st, r) = call_json(
            &router,
            Method::POST,
            "/api/tenants/c360-names/master/sales-orders",
            &owner_auth,
            Some(json!({
                "id": "SO-HTTP-360",
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-HTTP-360",
                "order_date": "2026-06-10",
                "requested_date": "2026-06-25",
                "currency": "USD",
                "status": "confirmed",
                "credit_status": "blocked",
                "lines": [{
                    "line_no": 1,
                    "item_id": "VALVE-100",
                    "description": "Hydraulic Valve",
                    "qty_ordered": "2",
                    "unit": "ea",
                    "unit_price": "400.00"
                }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{r}");

        let (st, released) = call_json(
            &router,
            Method::POST,
            "/api/tenants/c360-names/sales/orders/SO-HTTP-360/blocks",
            &diane_auth,
            Some(json!({
                "company": "US01",
                "credit_status": "released",
                "reason": "Wire transfer confirmed"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{released}");

        let (st, c360) = call_json(
            &router,
            Method::GET,
            "/api/tenants/c360-names/sales/customers/CUST-HTTP-360/360?company=US01",
            &shari_auth,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{c360}");

        let history = c360["data"]["credit_history"]
            .as_array()
            .expect("credit_history array");
        let diane_ev = history
            .iter()
            .find(|ev| ev["actor_id"] == diane.user_id)
            .expect("diane audit event");
        assert_eq!(diane_ev["actor_name"], "Diane Accountant");
    }
}
