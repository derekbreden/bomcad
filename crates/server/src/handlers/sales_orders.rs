use axum::http::StatusCode;
use bomcad_sales::orders_service::fulfillment::{
    CancelSalesOrderRequest, RescheduleSalesOrderRequest, ShipSalesOrderRequest, cancel_order,
    reschedule_order, ship_order,
};
use bomcad_sales::orders_service::margin::{
    AppliedCredit, DeliveryInvoice, DeliveryLine, LineBilling, MarginChange, MarginEntry, MarginLine,
    MarginQuery, OrderMargin, post_delivery_invoice,
    OrderReceivable, change_order_margin, order_margin,
};
use bomcad_sales::orders_service::pickup::{PickupRequest, STAFF_NOTE_LIMIT, hold_order, pick_up_order};
use bomcad_sales::orders_service::quotes::{
    AwardSalesQuoteRequest, CreateSalesQuoteRequest, InvoiceQuoteLine, InvoiceQuoteRequest,
    ListSalesQuotesQuery, QuoteActionRequest, QuoteLineOverrideInput, QuotePdfQuery,
    QuoteRevisionsQuery, ReviseQuoteRequest, accept_quote, award_quote, create_quote,
    evaluate_quote_matrix, expire_quote, invoice_quote, list_quotes, quote_revisions,
    render_quote_pdf_bytes, revise_quote, send_quote,
};
use bomcad_sales::orders_service::{SalesOrdersCaller, SalesOrdersError};
use serde::Deserialize;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;

use crate::caller::TenantContext;
use crate::envelope::{
    ApiCreated, ApiCreatedResult, ApiError, ApiOk, ApiResult, BinaryReply, JsonBody,
    OptionalJsonBody, PathParams, QueryParams,
};
use crate::schema::{
    ApiSchema, QueryParamSpec, QuerySchema, SchemaRegistry, impl_object_schema, object_schema, qp_i32, qp_str,
};

#[derive(Debug, Deserialize)]
pub struct SalesOrderIdPath {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct QuoteIdPath {
    pub id: String,
}

fn sales_caller(ctx: &TenantContext) -> SalesOrdersCaller<'_> {
    SalesOrdersCaller {
        actor: ctx.actor(),
        is_agent: ctx.is_agent(),
    }
}

fn map_sales_err(err: SalesOrdersError) -> ApiError {
    match err {
        SalesOrdersError::Validation(msg) => ApiError::validation(msg),
        SalesOrdersError::NotFound(msg) => ApiError::not_found("NOT_FOUND", msg),
        SalesOrdersError::Forbidden(msg) => ApiError::forbidden("INSUFFICIENT_PERMISSION", msg),
        SalesOrdersError::Conflict(msg) => {
            ApiError::custom(StatusCode::CONFLICT, "CONFLICT", msg, None)
        }
        SalesOrdersError::Unprocessable {
            code,
            message,
            details,
        } => ApiError::custom(StatusCode::UNPROCESSABLE_ENTITY, code, message, Some(details)),
        SalesOrdersError::Internal(msg) => ApiError::internal(msg),
        SalesOrdersError::Erp(e) => e.into(),
    }
}

impl QuerySchema for ListSalesQuotesQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_str(reg, "customer_id"), qp_i32(reg, "utc_offset_minutes")]
    }
}

impl QuerySchema for QuotePdfQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_i32(reg, "utc_offset_minutes")]
    }
}

impl QuerySchema for QuoteRevisionsQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company"), qp_i32(reg, "utc_offset_minutes")]
    }
}

#[derive(Deserialize)]
#[serde(transparent)]
pub struct HoldRequest(bomcad_master::SalesOrderRecord);

impl ApiSchema for HoldRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("HoldRequest", |r| {
            let mut terms = object_schema(vec![
                ("tax_rate", String::schema(r), false),
                ("staff_note", serde_json::json!({"type":"string","maxLength":STAFF_NOTE_LIMIT}), false),
            ]);
            terms["additionalProperties"] = JsonValue::Bool(false);
            let mut config = object_schema(vec![("pickup_hold", terms, true)]);
            config["additionalProperties"] = JsonValue::Bool(false);
            let line = object_schema(vec![
                ("line_no", u32::schema(r), true),
                ("item_id", String::schema(r), true),
                ("description", String::schema(r), true),
                ("qty_ordered", String::schema(r), true),
                ("qty_shipped", String::schema(r), false),
                ("unit", String::schema(r), true),
                ("unit_price", String::schema(r), true),
                ("requested_date", chrono::NaiveDate::schema(r), false),
                ("configuration_json", config, true),
            ]);
            object_schema(vec![
                ("id", String::schema(r), true),
                ("company", String::schema(r), true),
                ("plant_id", String::schema(r), true),
                ("customer_id", String::schema(r), true),
                ("order_date", chrono::NaiveDate::schema(r), true),
                ("requested_date", chrono::NaiveDate::schema(r), true),
                ("currency", String::schema(r), true),
                ("payment_terms_days", serde_json::json!({"type":"integer", "enum":[0]}), false),
                ("status", crate::schema::string_enum(&["confirmed"]), true),
                ("lines", serde_json::json!({"type":"array","minItems":1,"maxItems":1,"items":line}), true),
            ])
        })
    }
}

impl ApiSchema for PickupRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("PickupRequest", |r| {
            let credit = object_schema(vec![
                ("credit_id", String::schema(r), true),
                ("customer_id", String::schema(r), true),
                ("customer_name", String::schema(r), true),
                ("amount", String::schema(r), true),
                ("available", String::schema(r), true),
            ]);
            object_schema(vec![
                ("company", String::schema(r), true),
                ("order_version", u64::schema(r), true),
                ("line_no", u32::schema(r), true),
                ("customer_id", String::schema(r), true),
                ("receipt_id", String::schema(r), true),
                ("date", chrono::NaiveDate::schema(r), true),
                ("part_id", String::schema(r), true),
                ("plant", String::schema(r), true),
                ("storage_location", String::schema(r), true),
                ("lot_id", String::schema(r), false),
                ("serial_no", String::schema(r), false),
                ("quantity", String::schema(r), true),
                ("unit_price", String::schema(r), true),
                ("currency", String::schema(r), true),
                ("tax_rate", String::schema(r), true),
                ("amount_paid", String::schema(r), true),
                ("payment", crate::schema::string_enum(&["cash", "card", "credit"]), true),
                ("credit", credit, false),
                ("cash_tendered", String::schema(r), false),
                ("confirmed", bool::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for ShipSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("ShipSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("shipment_id", String::schema(r), false),
                ("posting_date", String::schema(r), false),
                ("storage_location", String::schema(r), false),
                ("carrier", String::schema(r), false),
                ("tracking_no", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), true),
            ])
        })
    }
}

impl ApiSchema for RescheduleSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("RescheduleSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("requested_date", String::schema(r), false),
                ("due_date", String::schema(r), false),
                ("reason", String::schema(r), false),
                ("expected_version", u64::schema(r), false),
                ("staff_note", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CancelSalesOrderRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CancelSalesOrderRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("reason", String::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for CreateSalesQuoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("CreateSalesQuoteRequest", |r| {
            object_schema(vec![
                ("id", String::schema(r), false),
                ("company", String::schema(r), false),
                ("customer_id", String::schema(r), true),
                ("title", String::schema(r), true),
                ("quote_date", String::schema(r), false),
                ("utc_offset_minutes", i32::schema(r), false),
                ("valid_until", String::schema(r), false),
                ("mode", String::schema(r), false),
                ("lines", Vec::<JsonValue>::schema(r), false),
                ("qty_options", Vec::<JsonValue>::schema(r), false),
                ("tax_amount", JsonValue::schema(r), false),
                ("notes", String::schema(r), false),
                ("customer_document", JsonValue::schema(r), false),
            ])
        })
    }
}

impl ApiSchema for AwardSalesQuoteRequest {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("AwardSalesQuoteRequest", |r| {
            object_schema(vec![
                ("company", String::schema(r), false),
                ("plant", String::schema(r), false),
                ("selected_qty", JsonValue::schema(r), true),
                ("requested_ship_date", String::schema(r), false),
                ("production_start", String::schema(r), false),
                ("utc_offset_minutes", i32::schema(r), false),
                ("customer_po", String::schema(r), false),
                ("create_work_order", bool::schema(r), false),
                ("deposit_pct", JsonValue::schema(r), false),
                ("part_id", String::schema(r), false),
                ("line_parts", BTreeMap::<String, String>::schema(r), false),
            ])
        })
    }
}

impl_object_schema!(QuoteLineOverrideInput, "QuoteLineOverrideInput", {
    "item_id": Option<String> => opt,
    "description": String,
    "qty": JsonValue,
    "unit": Option<String> => opt,
    "unit_price": JsonValue,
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
    "tax_amount": JsonValue => opt,
    "lines": Option<Vec<QuoteLineOverrideInput>> => opt,
    "reason": Option<String> => opt,
});

impl_object_schema!(QuoteActionRequest, "QuoteActionRequest", {
    "utc_offset_minutes": Option<i32> => opt,
    "offer_key": Option<String> => opt,
    "company": Option<String> => opt,
    "recipient_email": Option<String> => opt,
    "customer_po": Option<String> => opt,
    "selected_qty": JsonValue => opt,
    "notes": Option<String> => opt,
    "reason": Option<String> => opt,
    "accepted_on": Option<chrono::NaiveDate> => opt,
});

impl_object_schema!(InvoiceQuoteLine, "InvoiceQuoteLine", {
    "description": String,
    "quantity": JsonValue,
    "unit_price": JsonValue,
});

impl_object_schema!(InvoiceQuoteRequest, "InvoiceQuoteRequest", {
    "utc_offset_minutes": Option<i32> => opt,
    "company": Option<String> => opt,
    "invoice_id": String,
    "date": Option<chrono::NaiveDate> => opt,
    "due_date": Option<chrono::NaiveDate> => opt,
    "lines": Option<Vec<InvoiceQuoteLine>> => opt,
    "tax_amount": JsonValue => opt,
    "customer_document": JsonValue => opt,
});

impl QuerySchema for MarginQuery {
    fn query_params(reg: &mut SchemaRegistry) -> Vec<QueryParamSpec> {
        vec![qp_str(reg, "company")]
    }
}

impl ApiSchema for MarginChange {
    fn schema(reg: &mut SchemaRegistry) -> JsonValue {
        reg.register("OrderMarginChange", |r| {
            let mut variant = |action, fields: Vec<(&str, JsonValue, bool)>| {
                let mut props = vec![
                    ("action", serde_json::json!({"type":"string", "const":action}), true),
                    ("company", String::schema(r), true),
                    ("expected_version", u64::schema(r), true),
                ];
                props.extend(fields);
                object_schema(props)
            };
            serde_json::json!({"oneOf": [
                variant("link", vec![("document_id", serde_json::json!({"type":"string"}), true)]),
                variant("remove", vec![("entry_id", serde_json::json!({"type":"string","format":"uuid"}), true)]),
                variant("record", vec![
                    ("reference", serde_json::json!({"type":"string"}), true),
                    ("amount", serde_json::json!({"type":"string"}), true),
                    ("date", serde_json::json!({"type":"string","format":"date"}), true),
                    ("category", crate::schema::string_enum(&["goods","freight","labor","packaging","outside","other"]), true),
                    ("line_no", serde_json::json!({"type":"integer"}), false),
                ])
            ]})
        })
    }
}

impl_object_schema!(DeliveryLine, "DeliveryInvoiceLine", {
    "line_no": u32,
    "part_id": String,
    "description": String,
    "quantity": String,
    "unit_price": String,
    "is_service": bool,
});

impl_object_schema!(DeliveryInvoice, "DeliveryInvoice", {
    "expected_version": u64,
    "company": String,
    "currency": String,
    "invoice_id": String,
    "date": chrono::NaiveDate,
    "due_date": chrono::NaiveDate => opt,
    "customer_id": String,
    "customer_name": String,
    "customer_po": String => opt,
    "revenue_account": String,
    "lines": Vec<DeliveryLine>,
    "tax_amount": String,
    "tax_note": String => opt,
    "ship_to_street": String => opt,
    "ship_to_city": String => opt,
    "ship_to_state": String => opt,
    "ship_to_postal_code": String => opt,
    "ship_to_country": String => opt,
    "deposit_credit_applied": String => opt,
    "deposit_id": String => opt,
});

impl_object_schema!(LineBilling, "OrderLineBilling", {
    "delivered": String,
    "invoice_ids": Vec<String>,
});

impl_object_schema!(AppliedCredit, "OrderInvoiceCredit", {
    "reference": String,
    "date": chrono::NaiveDate,
    "amount": String,
});

impl_object_schema!(OrderReceivable, "OrderReceivable", {
    "total": String,
    "open_amount": String,
    "due_date": chrono::NaiveDate,
    "credits": Vec<AppliedCredit>,
});

impl_object_schema!(MarginLine, "OrderMarginLine", {
    "billing": LineBilling => opt,
    "line_no": u32,
    "estimated_unit_cost": String => opt,
    "delivered_cost": String => opt,
    "unbilled": String,
    "uncosted": String,
});

impl_object_schema!(MarginEntry, "OrderMarginEntry", {
    "receivable": OrderReceivable => opt,
    "kind": String,
    "reference": String,
    "date": chrono::NaiveDate,
    "amount": String,
    "detail": String,
    "entry_id": String => opt,
});

impl_object_schema!(OrderMargin, "OrderMargin", {
    "version": u64,
    "customer_name": String,
    "can_edit": bool,
    "can_invoice": bool,
    "materials_only": bool,
    "order_value": String,
    "estimated_cost": String => opt,
    "estimated_margin": String => opt,
    "delivered_value": String,
    "delivered_estimate": String => opt,
    "invoiced": String,
    "credits": String,
    "goods_cost": String,
    "return_cost_change": String,
    "additional_cost": String,
    "contribution": String => opt,
    "lines": Vec<MarginLine>,
    "entries": Vec<MarginEntry>,
    "available": Vec<MarginEntry>,
    "gaps": Vec<String>,
});

pub async fn get_order_margin(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    QueryParams(query): QueryParams<MarginQuery>,
) -> ApiResult<OrderMargin> {
    let view = order_margin(&ctx.db, sales_caller(&ctx), &path.id, query).map_err(map_sales_err)?;
    Ok(ApiOk::ok(view).with_tenant(ctx.tenant()))
}

pub async fn post_order_margin(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<MarginChange>,
) -> ApiResult<OrderMargin> {
    let view = change_order_margin(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    ctx.publish_event(serde_json::json!({"kind":"so.margin_changed","sales_order_id":path.id}));
    Ok(ApiOk::ok(view).with_tenant(ctx.tenant()))
}

pub async fn post_sales_delivery_invoice(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<DeliveryInvoice>,
) -> ApiResult<OrderMargin> {
    let view = post_delivery_invoice(
        &ctx.db, &ctx.tenant_dir()?, sales_caller(&ctx), &path.id, body,
    ).map_err(map_sales_err)?;
    ctx.publish_event(serde_json::json!({"kind":"so.margin_changed","sales_order_id":path.id}));
    Ok(ApiOk::ok(view).with_tenant(ctx.tenant()))
}

pub async fn post_order_hold(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(HoldRequest(order)): JsonBody<HoldRequest>,
) -> ApiCreatedResult<JsonValue> {
    if order.id != path.id {
        return Err(ApiError::validation("Check the order number before placing the hold."));
    }
    let outcome = hold_order(&ctx.db, sales_caller(&ctx), order).map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_order_pickup(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<PickupRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = pick_up_order(&ctx.db, &ctx.tenant_dir()?, sales_caller(&ctx), &path.id, body)
        .map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_ship_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<ShipSalesOrderRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = ship_order(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_reschedule_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    JsonBody(body): JsonBody<RescheduleSalesOrderRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        reschedule_order(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_cancel_sales_order(
    ctx: TenantContext,
    PathParams(path): PathParams<SalesOrderIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<CancelSalesOrderRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        cancel_order(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiOk::ok(data).with_tenant(ctx.tenant()))
}

pub async fn post_quote_matrix(
    ctx: TenantContext,
    JsonBody(body): JsonBody<JsonValue>,
) -> ApiResult<JsonValue> {
    let outcome =
        evaluate_quote_matrix(&ctx.db, sales_caller(&ctx), body).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn get_sales_quotes(
    ctx: TenantContext,
    QueryParams(query): QueryParams<ListSalesQuotesQuery>,
) -> ApiResult<JsonValue> {
    let outcome = list_quotes(&ctx.db, sales_caller(&ctx), query).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_sales_quote(
    ctx: TenantContext,
    JsonBody(body): JsonBody<CreateSalesQuoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = create_quote(&ctx.db, sales_caller(&ctx), body).map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn post_award_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    JsonBody(body): JsonBody<AwardSalesQuoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let outcome = award_quote(&ctx.db, &ctx.tenant_dir()?, sales_caller(&ctx), &path.id, body)
        .map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_sales_quote_pdf(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    QueryParams(query): QueryParams<QuotePdfQuery>,
) -> Result<BinaryReply, ApiError> {
    let (bytes, filename) = render_quote_pdf_bytes(&ctx.db, sales_caller(&ctx), &path.id, query)
        .map_err(map_sales_err)?;
    Ok(BinaryReply::new("application/pdf", filename, bytes).inline())
}

pub async fn post_invoice_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    JsonBody(body): JsonBody<InvoiceQuoteRequest>,
) -> ApiCreatedResult<JsonValue> {
    let tenant_dir = ctx.tenant_dir()?;
    let outcome = invoice_quote(&ctx.db, &tenant_dir, sales_caller(&ctx), &path.id, body)
        .map_err(map_sales_err)?;
    let data = ctx.emit_events(outcome.data, outcome.notify_event);
    Ok(ApiCreated::new(data).with_tenant(ctx.tenant()))
}

pub async fn get_sales_quote_revisions(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    QueryParams(query): QueryParams<QuoteRevisionsQuery>,
) -> ApiResult<JsonValue> {
    let outcome =
        quote_revisions(&ctx.db, sales_caller(&ctx), &path.id, query).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_revise_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<ReviseQuoteRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        revise_quote(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_send_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<QuoteActionRequest>,
) -> ApiResult<JsonValue> {
    let outcome = send_quote(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_accept_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<QuoteActionRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        accept_quote(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}

pub async fn post_expire_sales_quote(
    ctx: TenantContext,
    PathParams(path): PathParams<QuoteIdPath>,
    OptionalJsonBody(body): OptionalJsonBody<QuoteActionRequest>,
) -> ApiResult<JsonValue> {
    let outcome =
        expire_quote(&ctx.db, sales_caller(&ctx), &path.id, body).map_err(map_sales_err)?;
    Ok(ApiOk::ok(outcome.data).with_tenant(ctx.tenant()))
}
