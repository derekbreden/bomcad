use axum::http::{HeaderName, StatusCode};
use bomcad_books::finance_service::{
    self, AccountantDownloadQuery, ClosePeriodBody, DimensionPnlQuery, Finance1099IrisRequest,
    FinanceCaller, FinanceConsolidationRequest, FinanceError, FinanceJournalQuery,
    PayrollFilingSummaryQuery, ReopenPeriodBody, ReverseJournalBody, StatementsQuery,
    Summary1099Query, TrialBalanceQuery,
};
use bomcad_integrations::adapters::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiOkOrBinary, ApiOkOrBinaryResult, ApiResult,
    BinaryReply, JsonBody, OptionalJsonBody, PathParams, QueryParams, RawBody,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, object_schema, qp_bool, qp_i32,
    qp_str, qp_usize,
};

#[derive(Debug, Default, Deserialize)]
pub struct Iris1099Query {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub download: Option<bool>,
}

impl QuerySchema for Iris1099Query {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "format"), qp_bool(reg, "download")]
    }
}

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

#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct PostJournalRequestBody(pub JsonValue);

impl ApiSchema for PostJournalRequestBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        let line_schema = reg.register("ManualJournalLineInput", |r| {
            object_schema(vec![
                ("account", String::schema(r), true),
                (
                    "debit",
                    json!({ "type": "string", "description": "Non-negative decimal string (exact 2dp)" }),
                    false,
                ),
                (
                    "credit",
                    json!({ "type": "string", "description": "Non-negative decimal string (exact 2dp)" }),
                    false,
                ),
                ("memo", String::schema(r), false),
                ("dimensions", json!({ "type": "object", "additionalProperties": true }), false),
            ])
        });
        reg.register("PostJournalRequestBody", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("entry_id", String::schema(r), false),
                ("date", String::schema(r), true),
                ("memo", String::schema(r), false),
                ("currency", String::schema(r), false),
                ("period", json!({ "oneOf": [{ "type": "integer" }, { "type": "string" }] }), false),
                ("lines", json!({ "type": "array", "minItems": 2, "items": line_schema }), true),
                ("sign_off", json!({ "type": "object", "additionalProperties": true }), false),
            ])
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct PostedJournalResponseBody(pub JsonValue);

impl ApiSchema for PostedJournalResponseBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PostedJournalResponseBody", |r| {
            object_schema(vec![
                (
                    "entry",
                    json!({
                        "type": "object",
                        "required": ["id", "company", "posting_date", "lines"],
                        "properties": {
                            "id": { "type": "string" },
                            "company": { "type": "string" },
                            "posting_date": { "type": "string", "format": "date" },
                            "reference": { "type": "string" },
                            "lines": { "type": "array", "items": { "type": "object", "additionalProperties": true } }
                        },
                        "additionalProperties": true
                    }),
                    true,
                ),
                ("event_id", String::schema(r), true),
            ])
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct BooksOpRequestBody(pub JsonValue);

impl ApiSchema for BooksOpRequestBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BooksOpRequestBody", |r| {
            json!({
                "type": "object",
                "description": "Operation-specific JSON parameters for /books/op/{op}. Decimal amounts must be strings; mutating operations require confirmed human sign_off and accept Idempotency-Key.",
                "properties": {
                    "company": String::schema(r),
                    "sign_off": {
                        "type": "object",
                        "properties": {
                            "confirmed": { "type": "boolean" },
                            "actor_id": { "type": "string" }
                        },
                        "additionalProperties": true
                    },
                    "expected_version": u64::schema(r)
                },
                "additionalProperties": true
            })
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct BooksOpResponseBody(pub JsonValue);

impl ApiSchema for BooksOpResponseBody {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("BooksOpResponseBody", |_r| {
            json!({
                "type": "object",
                "description": "Operation-specific Books result payload (accounts, balances, subledger rows, bills, invoices, checks, or period close report).",
                "additionalProperties": true
            })
        })
    }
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
            qp_str(reg, "dimension_key"),
            qp_str(reg, "dimension_type"),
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
                ("bank_reconciliation_waiver_reason", String::schema(r), false),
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

fn run_consolidation(
    ctx: &TenantContext,
    req: &FinanceConsolidationRequest,
) -> Result<JsonValue, ApiError> {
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
    ctx.run_verified_consolidation(
        &authorized_principals,
        &targets,
        as_of,
        reporting_currency,
        &fx,
    )
    .map_err(ApiError::from)
}

pub async fn post_consolidation(
    ctx: TenantContext,
    OptionalJsonBody(req): OptionalJsonBody<FinanceConsolidationRequest>,
) -> ApiResult<JsonValue> {
    let data = run_consolidation(&ctx, &req)?;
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
    JsonBody(payload): JsonBody<PostJournalRequestBody>,
) -> ApiCreatedResult<PostedJournalResponseBody> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = finance_service::post_journal(&ctx.db, &tenant_dir, finance_caller(&ctx), payload.0)
        .map_err(map_finance_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(PostedJournalResponseBody(data)).with_tenant(ctx.tenant()))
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
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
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
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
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
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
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

fn iris_download_reply(data: &JsonValue) -> BinaryReply {
    let fmt = data["format"].as_str().unwrap_or("csv");
    let tax_year = data["tax_year"].as_i64().unwrap_or(0);
    let content = data["content"].as_str().unwrap_or("");
    let (content_type, ext) = if fmt == "xml" {
        ("application/xml; charset=utf-8", "xml")
    } else {
        ("text/csv; charset=utf-8", "csv")
    };
    let bytes = content.as_bytes().to_vec();
    let digest = sha256_hex(&bytes);
    BinaryReply::new(content_type, format!("iris-1099-{tax_year}.{ext}"), bytes)
        .with_header(HeaderName::from_static("x-bomcad-sha256"), &digest)
}

pub async fn post_1099_iris(
    ctx: TenantContext,
    QueryParams(query): QueryParams<Iris1099Query>,
    OptionalJsonBody(mut req): OptionalJsonBody<Finance1099IrisRequest>,
) -> ApiOkOrBinaryResult<JsonValue> {
    if let Some(fmt) = query.format {
        req.format = Some(fmt);
    }
    let tenant_dir = ctx.tenant_dir()?;
    let data = finance_service::post_1099_iris(&ctx.db, &tenant_dir, finance_caller(&ctx), req)
        .map_err(map_finance_err)?;
    if query.download == Some(true) {
        return Ok(ApiOkOrBinary::Binary(iris_download_reply(&data)));
    }
    Ok(ApiOkOrBinary::Json(ApiOk::ok(data).with_tenant(ctx.tenant())))
}

pub async fn post_books_op(
    ctx: TenantContext,
    PathParams(path): PathParams<BooksOpPath>,
    OptionalJsonBody(body): OptionalJsonBody<BooksOpRequestBody>,
) -> ApiResult<BooksOpResponseBody> {
    let tenant_dir = ctx.tenant_dir()?;
    let params = if body.0.is_null() { json!({}) } else { body.0 };
    let outcome = finance_service::execute_books_op(
        &ctx.db,
        &tenant_dir,
        finance_caller(&ctx),
        &path.op,
        params,
    )
    .map_err(map_finance_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(BooksOpResponseBody(data)).with_tenant(ctx.tenant()))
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
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}
