use bomcad_sales::workbench::{
    self, CompanyQuery, ConfiguratorDomainsRequest, ConfiguratorFamiliesQuery,
    ConfigureVariantRequest,
};
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiOk, ApiResult, JsonBody, PathParams, QueryParams,
};
use crate::handlers::sales_workbench::{map_workbench_err, workbench_caller};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct FamilyCodePath {
    pub code: String,
}

impl QuerySchema for ConfiguratorFamiliesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            QueryParamSpec {
                name: "company",
                required: false,
                schema: String::schema(reg),
            },
            QueryParamSpec {
                name: "include_samples",
                required: false,
                schema: bool::schema(reg),
            },
        ]
    }
}

impl ApiSchema for ConfigureVariantRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ConfigureVariantRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("family_id", String::schema(r), true),
                ("selections", JsonValue::schema(r), false),
                ("options", JsonValue::schema(r), false),
                ("qty", JsonValue::schema(r), false),
                ("customer_id", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ConfiguratorDomainsRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ConfiguratorDomainsRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("family_id", String::schema(r), true),
                ("selections", JsonValue::schema(r), false),
                ("options", JsonValue::schema(r), false),
            ])
        })
    }
}

pub async fn list_families(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ConfiguratorFamiliesQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::list_families(&ctx.db, ctx.tenant(), &caller, &query)
        .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn configure_variant(
    ctx: TenantContext,
    JsonBody(req): JsonBody<ConfigureVariantRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let tenant_dir = ctx.tenant_dir()?;
    let data = workbench::configure_variant(&ctx.db, ctx.tenant(), &tenant_dir, &caller, req)
        .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn evaluate_domains(
    ctx: TenantContext,
    JsonBody(req): JsonBody<ConfiguratorDomainsRequest>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::evaluate_domains(&ctx.db, &caller, req).map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn list_custom_families(
    ctx: TenantContext,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::list_custom_families(&ctx.db, &caller, query.company.as_deref())
        .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_custom_family(
    ctx: TenantContext,
    JsonBody(payload): JsonBody<JsonValue>,
) -> ApiCreatedResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome = workbench::create_custom_family(&ctx.db, ctx.tenant(), &caller, payload)
        .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiCreated::new(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn get_custom_family(
    ctx: TenantContext,
    PathParams(path): PathParams<FamilyCodePath>,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let data = workbench::get_custom_family(
        &ctx.db,
        ctx.tenant(),
        &caller,
        &path.code,
        query.company.as_deref(),
    )
    .map_err(map_workbench_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn update_custom_family(
    ctx: TenantContext,
    PathParams(path): PathParams<FamilyCodePath>,
    JsonBody(payload): JsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome =
        workbench::update_custom_family(&ctx.db, ctx.tenant(), &caller, &path.code, payload)
            .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}

pub async fn delete_custom_family(
    ctx: TenantContext,
    PathParams(path): PathParams<FamilyCodePath>,
    QueryParams(query): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let caller = workbench_caller(&ctx);
    let outcome =
        workbench::delete_custom_family(&ctx.db, &caller, &path.code, query.company.as_deref())
            .map_err(map_workbench_err)?;
    for ev in outcome.events {
        ctx.publish_event(ev);
    }
    Ok(ApiOk::ok(outcome.payload).with_tenant(ctx.tenant()))
}
