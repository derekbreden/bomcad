use bomcad_crm::{
    AssignCustomerOwnerRequest, BlanketLineInput, BlanketReleaseLineInput, CreateActivityRequest,
    CreateBlanketOrderRequest, CreateBlanketReleaseRequest, CreateOpportunityRequest,
    CreateRmaLineInput, CreateRmaRequest, CrmContext, CrmEngine, FlexAddressInput,
    IssueCreditMemoRequest, ListFollowUpsQuery, ListOpportunitiesQuery, MemberInfo,
    QuoteActionRequest, QuoteLineOverrideInput, ReceiveRmaLineInput, ReceiveRmaRequest,
    ReviseQuoteRequest, UpdateActivityRequest, UpdateOpportunityRequest, UpsertShipToRequest,
};
use bomcad_erp_core::Permission;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, JsonBody, OptionalJsonBody,
    PathParams, QueryParams,
};
use crate::handlers::escalations::CompanyQuery;
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_object_schema, qparam,
};

pub(crate) const PERMS_SALES_WRITE: &[Permission] = &[Permission::WriteSales, Permission::Admin];
pub(crate) const PERMS_CUSTOMER_ADMIN: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];
pub(crate) const PERMS_QUOTE_REVISE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ConfigureQuote,
    Permission::Admin,
];
pub(crate) const PERMS_RMA_CREATE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageQuality,
    Permission::Admin,
];
pub(crate) const PERMS_RMA_RECEIVE: &[Permission] = &[
    Permission::PostStock,
    Permission::ManageQuality,
    Permission::Admin,
];
pub(crate) const PERMS_RMA_CREDIT: &[Permission] = &[
    Permission::PostJournal,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

#[derive(Debug, Deserialize)]
pub struct CrmIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct ShipToPath {
    pub id: String,
    pub loc_id: String,
}

fn load_crm_members(ctx: &TenantContext) -> Result<Vec<MemberInfo>, ApiError> {
    let rows = ctx.tenant_members()?;
    Ok(rows
        .into_iter()
        .map(|row| MemberInfo {
            user_id: row.user.user_id,
            display_name: row.user.display_name,
            email: row.user.email,
            roles: row.membership.roles,
            is_active: row.user.is_active,
        })
        .collect())
}

// ---------------------------------------------------------------- Opportunities & Forecast

pub async fn list_opportunities(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListOpportunitiesQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::list_opportunities(&ctx.db, &crm, &query)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_opportunity(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateOpportunityRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::create_opportunity(&ctx.db, &crm, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_opportunity(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::get_opportunity(&ctx.db, &crm, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn update_opportunity(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<UpdateOpportunityRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::update_opportunity(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn pipeline_forecast(
    ctx: TenantContext,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::pipeline_forecast(&ctx.db, &crm, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Activities & Follow-Ups

pub async fn list_customer_activities(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::list_customer_activities(&ctx.db, &crm, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_customer_activity(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<CreateActivityRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::create_customer_activity(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn update_activity(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<UpdateActivityRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::update_activity(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn list_follow_ups(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListFollowUpsQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::list_follow_ups(&ctx.db, &crm, &query)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Account Owners & Ship-To

pub async fn get_customer_owner(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::get_customer_owner(&ctx.db, &crm, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn assign_customer_owner(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<AssignCustomerOwnerRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::assign_customer_owner(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn list_customer_ship_to(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::list_customer_ship_to(&ctx.db, &crm, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_customer_ship_to(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<UpsertShipToRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::create_customer_ship_to(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn update_customer_ship_to(
    ctx: TenantContext,
    PathParams(path): PathParams<ShipToPath>,
    JsonBody(req): JsonBody<UpsertShipToRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::update_customer_ship_to(&ctx.db, &crm, &path.id, &path.loc_id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn delete_customer_ship_to(
    ctx: TenantContext,
    PathParams(path): PathParams<ShipToPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::delete_customer_ship_to(
        &ctx.db,
        &crm,
        &path.id,
        &path.loc_id,
        q.company.as_deref(),
    )?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Blanket Purchase Orders

pub async fn list_blanket_orders(
    ctx: TenantContext,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::list_blanket_orders(&ctx.db, &crm, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_blanket_order(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateBlanketOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::create_blanket_order(&ctx.db, &crm, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_blanket_order(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::get_blanket_order(&ctx.db, &crm, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_blanket_release(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<CreateBlanketReleaseRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::create_blanket_release(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Quote Revisions & Lifecycle

#[derive(Deserialize)]
pub struct QuoteHistoryQuery {
    pub company: Option<String>,
    pub utc_offset_minutes: Option<i16>,
}

impl QuerySchema for QuoteHistoryQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qparam("company", String::schema(reg)), qparam("utc_offset_minutes", i32::schema(reg))]
    }
}

pub async fn get_quote_revisions(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<QuoteHistoryQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::get_quote_revisions(&ctx.db, &crm, &path.id, q.company.as_deref(), q.utc_offset_minutes)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn revise_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<ReviseQuoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::revise_quote(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn send_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<QuoteActionRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::send_quote(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn accept_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<QuoteActionRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::accept_quote(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn expire_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<QuoteActionRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::expire_quote(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- RMAs & AR Credit Memos

pub async fn list_rmas(
    ctx: TenantContext,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::list_rmas(&ctx.db, &crm, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn create_rma(
    ctx: TenantContext,
    JsonBody(req): JsonBody<CreateRmaRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::create_rma(&ctx.db, &crm, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_rma(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    QueryParams(q): QueryParams<CompanyQuery>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::get_rma(&ctx.db, &crm, &path.id, q.company.as_deref())?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn receive_rma(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    JsonBody(req): JsonBody<ReceiveRmaRequest>,
) -> ApiResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data = CrmEngine::receive_rma(&ctx.db, &crm, &path.id, req)?;
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn issue_rma_credit_memo(
    ctx: TenantContext,
    PathParams(path): PathParams<CrmIdPath>,
    OptionalJsonBody(req): OptionalJsonBody<IssueCreditMemoRequest>,
) -> ApiCreatedResult<JsonValue> {
    let members = load_crm_members(&ctx)?;
    let attachments_dir = ctx.tenant_dir()?.join("attachments");
    let crm = CrmContext {
        actor: ctx.actor(),
        members: &members,
    };
    let data =
        CrmEngine::issue_rma_credit_memo(&ctx.db, &crm, &attachments_dir, &path.id, req)?;
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

// ---------------------------------------------------------------- Query & OpenAPI schemas

impl QuerySchema for ListOpportunitiesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("company", String::schema(reg)),
            qparam("stage", String::schema(reg)),
            qparam("owner_user_id", String::schema(reg)),
            qparam("customer_id", String::schema(reg)),
            qparam("include_closed", bool::schema(reg)),
        ]
    }
}

impl QuerySchema for ListFollowUpsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![
            qparam("company", String::schema(reg)),
            qparam("owner_user_id", String::schema(reg)),
            qparam("customer_id", String::schema(reg)),
            qparam("include_completed", bool::schema(reg)),
            qparam("overdue_only", bool::schema(reg)),
        ]
    }
}

impl_object_schema!(CreateOpportunityRequest, "CreateOpportunityRequest", {
    "company": Option<String> => opt,
    "title": String,
    "customer_id": String,
    "stage": Option<String> => opt,
    "amount": Decimal,
    "currency": Option<String> => opt,
    "probability_pct": Option<i32> => opt,
    "expected_close_date": Option<String> => opt,
    "owner_user_id": Option<String> => opt,
    "quote_id": Option<String> => opt,
    "sales_order_id": Option<String> => opt,
    "next_step": Option<String> => opt,
    "loss_reason": Option<String> => opt,
    "notes": Option<String> => opt,
});

impl_object_schema!(UpdateOpportunityRequest, "UpdateOpportunityRequest", {
    "company": Option<String> => opt,
    "title": Option<String> => opt,
    "stage": Option<String> => opt,
    "amount": Option<Decimal> => opt,
    "probability_pct": Option<i32> => opt,
    "expected_close_date": Option<String> => opt,
    "owner_user_id": Option<String> => opt,
    "quote_id": Option<String> => opt,
    "sales_order_id": Option<String> => opt,
    "next_step": Option<String> => opt,
    "loss_reason": Option<String> => opt,
    "notes": Option<String> => opt,
});

impl_object_schema!(CreateActivityRequest, "CreateCrmActivityRequest", {
    "company": Option<String> => opt,
    "kind": String,
    "subject": String,
    "summary": String => opt,
    "outcome": Option<String> => opt,
    "contact_name": Option<String> => opt,
    "contact_email": Option<String> => opt,
    "contact_phone": Option<String> => opt,
    "occurred_at": Option<String> => opt,
    "follow_up_due_date": Option<String> => opt,
    "owner_user_id": Option<String> => opt,
    "opportunity_id": Option<String> => opt,
    "sales_order_id": Option<String> => opt,
});

impl_object_schema!(UpdateActivityRequest, "UpdateCrmActivityRequest", {
    "company": Option<String> => opt,
    "subject": Option<String> => opt,
    "summary": Option<String> => opt,
    "outcome": Option<String> => opt,
    "follow_up_due_date": Option<String> => opt,
    "follow_up_completed": Option<bool> => opt,
    "owner_user_id": Option<String> => opt,
});

impl_object_schema!(AssignCustomerOwnerRequest, "AssignCustomerOwnerRequest", {
    "company": Option<String> => opt,
    "owner_user_id": String,
});

impl_object_schema!(FlexAddressInput, "CrmPostalAddressInput", {
    "street": Option<String> => opt,
    "street2": Option<String> => opt,
    "city": Option<String> => opt,
    "state": Option<String> => opt,
    "postal_code": Option<String> => opt,
    "country_iso2": Option<String> => opt,
});

impl_object_schema!(UpsertShipToRequest, "UpsertShipToRequest", {
    "company": Option<String> => opt,
    "label": String,
    "recipient_name": Option<String> => opt,
    "phone": Option<String> => opt,
    "email": Option<String> => opt,
    "address": Option<FlexAddressInput> => opt,
    "street": Option<String> => opt,
    "street2": Option<String> => opt,
    "city": Option<String> => opt,
    "state": Option<String> => opt,
    "postal_code": Option<String> => opt,
    "country_iso2": Option<String> => opt,
    "delivery_instructions": Option<String> => opt,
    "is_default": Option<bool> => opt,
});

impl_object_schema!(BlanketLineInput, "BlanketLineInput", {
    "item_id": String,
    "description": Option<String> => opt,
    "agreed_qty": Decimal,
    "unit_price": Decimal,
    "unit": Option<String> => opt,
});

impl_object_schema!(CreateBlanketOrderRequest, "CreateBlanketOrderRequest", {
    "company": Option<String> => opt,
    "customer_id": String,
    "blanket_po_number": String,
    "valid_from": String,
    "valid_until": String,
    "plant_id": Option<String> => opt,
    "currency": Option<String> => opt,
    "max_value": Option<Decimal> => opt,
    "ship_to_id": Option<String> => opt,
    "notes": Option<String> => opt,
    "lines": Vec<BlanketLineInput>,
});

impl_object_schema!(BlanketReleaseLineInput, "BlanketReleaseLineInput", {
    "line_no": Option<u32> => opt,
    "item_id": Option<String> => opt,
    "release_qty": Decimal,
});

impl_object_schema!(CreateBlanketReleaseRequest, "CreateBlanketReleaseRequest", {
    "company": Option<String> => opt,
    "requested_date": String,
    "ship_to_id": Option<String> => opt,
    "notes": Option<String> => opt,
    "lines": Vec<BlanketReleaseLineInput>,
});

impl_object_schema!(QuoteLineOverrideInput, "QuoteLineOverrideInput", {
    "item_id": Option<String> => opt,
    "description": String,
    "qty": Decimal,
    "unit": Option<String> => opt,
    "unit_price": Decimal,
    "taxable": bool => opt,
});

impl_object_schema!(ReviseQuoteRequest, "ReviseQuoteRequest", {
    "utc_offset_minutes": Option<i32> => opt,
    "offer_key": Option<String> => opt,
    "customer_request": Option<String> => opt,
    "proposed_lines": Option<Vec<JsonValue>> => opt,
    "company": Option<String> => opt,
    "title": Option<String> => opt,
    "notes": Option<String> => opt,
    "valid_until": Option<String> => opt,
    "tax_amount": Option<Decimal> => opt,
    "lines": Option<Vec<QuoteLineOverrideInput>> => opt,
    "reason": Option<String> => opt,
});

impl_object_schema!(QuoteActionRequest, "QuoteActionRequest", {
    "utc_offset_minutes": Option<i32> => opt,
    "offer_key": Option<String> => opt,
    "company": Option<String> => opt,
    "recipient_email": Option<String> => opt,
    "customer_po": Option<String> => opt,
    "selected_qty": Option<Decimal> => opt,
    "notes": Option<String> => opt,
    "reason": Option<String> => opt,
    "accepted_on": Option<NaiveDate> => opt,
});

impl_object_schema!(CreateRmaLineInput, "CreateRmaLineInput", {
    "line_no": Option<u32> => opt,
    "item_id": String,
    "description": Option<String> => opt,
    "qty_authorized": Decimal,
    "unit_price": Option<Decimal> => opt,
    "unit": Option<String> => opt,
    "disposition": Option<String> => opt,
});

impl_object_schema!(CreateRmaRequest, "CreateRmaRequest", {
    "company": Option<String> => opt,
    "sales_order_id": Option<String> => opt,
    "customer_id": Option<String> => opt,
    "plant_id": Option<String> => opt,
    "reason": String,
    "notes": Option<String> => opt,
    "lines": Vec<CreateRmaLineInput>,
});

impl_object_schema!(ReceiveRmaLineInput, "ReceiveRmaLineInput", {
    "item_id": String,
    "qty_received": Decimal,
    "lot_id": Option<String> => opt,
    "unit_cost": Option<Decimal> => opt,
});

impl_object_schema!(ReceiveRmaRequest, "ReceiveRmaRequest", {
    "company": Option<String> => opt,
    "plant_id": Option<String> => opt,
    "storage_location": Option<String> => opt,
    "bucket": Option<String> => opt,
    "posting_date": Option<String> => opt,
    "inspection_notes": Option<String> => opt,
    "lines": Vec<ReceiveRmaLineInput>,
});

impl_object_schema!(IssueCreditMemoRequest, "IssueRmaCreditMemoRequest", {
    "company": Option<String> => opt,
    "posting_date": Option<String> => opt,
    "revenue_account": Option<String> => opt,
    "ar_account": Option<String> => opt,
    "memo": Option<String> => opt,
    "amount": Option<Decimal> => opt,
    "allow_without_receipt": bool => opt,
    "adjustment_reason": Option<String> => opt,
});
