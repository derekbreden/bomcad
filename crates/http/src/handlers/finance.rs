use axum::http::{HeaderName, StatusCode};
use bomcad_books::finance_service::{
    self, AccountantDownloadQuery, ClosePeriodBody, DimensionPnlQuery, Finance1099IrisRequest,
    FinanceCaller, FinanceConsolidationRequest, FinanceError, FinanceJournalQuery, FinanceOutcome,
    PayrollFilingSummaryQuery, ReopenPeriodBody, ReverseJournalBody, StatementsQuery,
    Summary1099Query, TrialBalanceQuery,
};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody,
    OptionalJsonBody, PathParams, QueryParams, RawBody,
};
use crate::schema::{ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema};

#[derive(Debug, Deserialize)]
pub struct JournalIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct PeriodPath {
    pub period: String,
}

#[derive(Debug, Deserialize)]
pub struct BooksOpPath {
    pub op: String,
}

fn finance_caller(ctx: &TenantContext) -> FinanceCaller<'_> {
    FinanceCaller {
        actor: ctx.actor(),
        display_name: ctx.display_name(),
        is_agent: ctx.is_agent(),
    }
}

fn map_finance_err(err: FinanceError) -> ApiError {
    match err {
        FinanceError::Validation(msg) => ApiError::validation(msg),
        FinanceError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        FinanceError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        FinanceError::Conflict(msg) => ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None),
        FinanceError::PayerEinMissing(msg) => ApiError::custom(
            StatusCode::UNPROCESSABLE_ENTITY,
            "PAYER_EIN_MISSING",
            msg,
            None,
        ),
        FinanceError::Erp(e) => e.into(),
    }
}

fn emit_outcome(ctx: &TenantContext, outcome: FinanceOutcome) -> JsonValue {
    if let Some(ev) = outcome.notify_event {
        ctx.publish_event(ev);
    }
    outcome.data
}

fn qp_str(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: String::schema(reg),
    }
}

fn qp_i32(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: i32::schema(reg),
    }
}

fn qp_bool(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: bool::schema(reg),
    }
}

fn qp_usize(reg: &mut SchemaRegistry, name: &'static str) -> QueryParamSpec {
    QueryParamSpec {
        name,
        required: false,
        schema: usize::schema(reg),
    }
}

impl QuerySchema for TrialBalanceQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "as_of")]
    }
}

impl QuerySchema for StatementsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "basis"),
            qp_str(reg, "from"),
            qp_str(reg, "to"),
            qp_i32(reg, "tax_year"),
        ]
    }
}

impl QuerySchema for DimensionPnlQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "dimension"),
            qp_str(reg, "basis"),
            qp_str(reg, "from"),
            qp_str(reg, "to"),
            qp_i32(reg, "tax_year"),
        ]
    }
}

impl QuerySchema for FinanceJournalQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "account"),
            qp_str(reg, "from"),
            qp_str(reg, "to"),
            qp_str(reg, "q"),
            qp_bool(reg, "include_reversed"),
            qp_str(reg, "order"),
            qp_usize(reg, "limit"),
            qp_usize(reg, "offset"),
        ]
    }
}

impl QuerySchema for Summary1099Query {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_i32(reg, "year"),
            qp_i32(reg, "tax_year"),
        ]
    }
}

impl QuerySchema for PayrollFilingSummaryQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_i32(reg, "year"),
            qp_i32(reg, "tax_year"),
        ]
    }
}

impl QuerySchema for AccountantDownloadQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qp_str(reg, "company"),
            qp_str(reg, "from"),
            qp_str(reg, "to"),
            qp_i32(reg, "tax_year"),
            qp_str(reg, "profile"),
            qp_bool(reg, "extended"),
        ]
    }
}

impl ApiSchema for ReverseJournalBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReverseJournalBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("date", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ClosePeriodBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ClosePeriodBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("require_bank_reconciliation", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for ReopenPeriodBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ReopenPeriodBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for Finance1099IrisRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("Finance1099IrisRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("tax_year", i32::schema(r), false),
                ("format", String::schema(r), false),
                ("preview", bool::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for FinanceConsolidationRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("FinanceConsolidationRequest", |r| {
            object_schema(vec![
                ("tenant_slugs", Vec::<String>::schema(r), false),
                ("companies", Vec::<String>::schema(r), false),
                ("as_of", String::schema(r), false),
                ("reporting_currency", String::schema(r), false),
                ("fx_rates", Vec::<JsonValue>::schema(r), false),
                ("company_overrides", JsonValue::schema(r), false),
            ])
        })
    }
}

pub async fn get_trial_balance(
    ctx: TenantContext,
    QueryParams(query): QueryParams<TrialBalanceQuery>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::get_trial_balance(&ctx.db, &tenant_dir, finance_caller(&ctx), &query)
        .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_financial_statements(
    ctx: TenantContext,
    QueryParams(query): QueryParams<StatementsQuery>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::get_financial_statements(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &query,
    )
    .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_schedule_f(
    ctx: TenantContext,
    QueryParams(query): QueryParams<StatementsQuery>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::get_schedule_f(&ctx.db, &tenant_dir, finance_caller(&ctx), &query)
        .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_dimension_pnl(
    ctx: TenantContext,
    QueryParams(query): QueryParams<DimensionPnlQuery>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::get_dimension_pnl(&ctx.db, &tenant_dir, finance_caller(&ctx), &query)
        .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_consolidation(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<FinanceConsolidationRequest>,
) -> ApiResult<JsonValue> {
    let as_of = finance_service::parse_optional_date(req.as_of.as_deref(), "as_of")
        .map_err(map_finance_err)?
        .unwrap_or_else(|| chrono::Utc::now().date_naive());
    let ordered_slugs = finance_service::resolve_consolidation_slugs(ctx.tenant(), &req.tenant_slugs);

    let mut authorized_principals = Vec::with_capacity(ordered_slugs.len());
    let mut authorized_dbs = Vec::with_capacity(ordered_slugs.len());
    for slug in &ordered_slugs {
        let (principal, db) = ctx.authorize_additional_tenant_read(slug)?;
        authorized_principals.push(principal);
        authorized_dbs.push((slug.clone(), db));
    }

    let callers_and_dbs: Vec<_> = authorized_principals
        .iter()
        .zip(authorized_dbs.iter())
        .map(|(p, (slug, db))| {
            (
                slug.clone(),
                FinanceCaller {
                    actor: &p.actor,
                    display_name: &p.display_name,
                    is_agent: p.is_agent,
                },
                std::sync::Arc::clone(db),
            )
        })
        .collect();

    let (targets, primary_currency) = finance_service::resolve_consolidation_targets(
        ctx.tenant(),
        &ordered_slugs,
        &req.companies,
        &req.company_overrides,
        &callers_and_dbs,
    )
    .map_err(map_finance_err)?;

    let reporting_currency = req.reporting_currency.unwrap_or(primary_currency);
    let fx = finance_service::parse_fx_table(&req.fx_rates, as_of).map_err(map_finance_err)?;

    let data = ctx.run_verified_consolidation(
        &authorized_principals,
        &targets,
        as_of,
        reporting_currency,
        &fx,
    )?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_finance_journal(
    ctx: TenantContext,
    QueryParams(query): QueryParams<FinanceJournalQuery>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data =
        finance_service::get_finance_journal(&ctx.db, &tenant_dir, finance_caller(&ctx), &query)
            .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_journal(
    ctx: TenantContext,
    JsonBody(payload): JsonBody<JsonValue>,
) -> ApiCreatedResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = finance_service::post_journal(&ctx.db, &tenant_dir, finance_caller(&ctx), payload)
        .map_err(map_finance_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_reverse_journal(
    ctx: TenantContext,
    PathParams(path): PathParams<JournalIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ReverseJournalBody>,
) -> ApiCreatedResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = finance_service::post_reverse_journal(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &path.id,
        body,
    )
    .map_err(map_finance_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_close_period(
    ctx: TenantContext,
    PathParams(path): PathParams<PeriodPath>,
    OptionalJsonBody(body): OptionalJsonBody<ClosePeriodBody>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = finance_service::post_close_period(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &path.period,
        body,
    )
    .map_err(map_finance_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_reopen_period(
    ctx: TenantContext,
    PathParams(path): PathParams<PeriodPath>,
    OptionalJsonBody(body): OptionalJsonBody<ReopenPeriodBody>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = finance_service::post_reopen_period(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &path.period,
        body,
    )
    .map_err(map_finance_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_1099_summary(
    ctx: TenantContext,
    QueryParams(query): QueryParams<Summary1099Query>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::get_1099_summary(&ctx.db, &tenant_dir, finance_caller(&ctx), &query)
        .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn get_payroll_filing_summary(
    ctx: TenantContext,
    QueryParams(query): QueryParams<PayrollFilingSummaryQuery>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::get_payroll_filing_summary(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &query,
    )
    .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_1099_iris(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<Finance1099IrisRequest>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::post_1099_iris(&ctx.db, &tenant_dir, finance_caller(&ctx), req)
        .map_err(map_finance_err)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_books_op(
    ctx: TenantContext,
    PathParams(path): PathParams<BooksOpPath>,
    OptionalJsonBody(body): OptionalJsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let params = if body.is_null() { json!({}) } else { body };
    let outcome = finance_service::execute_books_op(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &path.op,
        params,
    )
    .map_err(map_finance_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn download_accountant_zip(
    ctx: TenantContext,
    QueryParams(query): QueryParams<AccountantDownloadQuery>,
) -> Result<BinaryReply, ApiError> {
    let tenant_dir = ctx.tenant_dir()?;
    let download = finance_service::build_accountant_zip_download(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &query,
    )
    .map_err(map_finance_err)?;
    Ok(
        BinaryReply::new("application/zip", download.filename, download.zip_bytes)
            .with_header(HeaderName::from_static("x-bomcad-sha256"), &download.sha256),
    )
}

pub async fn post_cpa_adjustments(
    ctx: TenantContext,
    raw: RawBody,
) -> ApiCreatedResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = finance_service::import_cpa_adjustments(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        raw.content_type(),
        &raw.bytes,
    )
    .map_err(map_finance_err)?;
    let data = emit_outcome(&ctx, outcome);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
