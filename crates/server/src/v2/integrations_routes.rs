//! Wave 3 external integration & signed webhook HTTP routes under `/api/v2/*`
//! (owned exclusively by S5-Live-Adapters-Eng).
//!
//! Security invariants:
//! - Every `/tenants/{tenant}/integrations/*` route fails closed via [`authenticate_for_tenant`].
//! - `GET /tenants/{tenant}/integrations/status` reports adapter readiness with ZERO secrets or paths.
//! - `POST /tenants/{tenant}/integrations/nacha` and `POST /tenants/{tenant}/integrations/payments/link`
//!   are strictly human-only (rejecting agent tokens with `403 FORBIDDEN`).
//! - `POST /tenants/{tenant}/integrations/payments/link` fails closed with `422 INTEGRATION_NOT_CONFIGURED`
//!   whenever credentials are not configured — NEVER fabricating `checkout.sandbox.local`.
//! - `POST /webhooks/{stripe,shopify,plaid}` enforce fail-closed cryptographic HMAC verification
//!   returning `401 UNAUTHORIZED` on missing secret, missing header, tampered payload, or expired replay window.

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use bomcad_erp_core::Permission;
use bomcad_integrations::adapters::banking::verify_plaid_webhook;
use bomcad_integrations::adapters::commerce_shipping_comms::verify_shopify_webhook;
use bomcad_integrations::adapters::payments::{
    DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS, NachaFileRequest, PaymentLinkRequest,
    PaymentRailAdapter, SQUARE_PRODUCTION_BASE_URL, STRIPE_PRODUCTION_BASE_URL, SquareAdapter,
    SquareConfig, StripeAdapter, StripeConfig, generate_nacha_file, verify_stripe_signature,
};
use bomcad_integrations::adapters::payroll_taxforms::{
    IrisExportRequest, export_iris_1099_csv, export_iris_1099_xml,
};
use bomcad_integrations::adapters::tax::{
    EconomicNexusTracker, NexusMeasurementWindow, StateSaleRecord,
};
use bomcad_integrations::adapters::{AdapterError, build_adapter_status_catalog};
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::V2State;
use super::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use super::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};

/// Environment variable names for external provider credentials & webhook secrets.
pub const ENV_STRIPE_SECRET_KEY: &str = "BOMCAD_STRIPE_SECRET_KEY";
pub const ENV_STRIPE_BASE_URL: &str = "BOMCAD_STRIPE_BASE_URL";
pub const ENV_STRIPE_WEBHOOK_SECRET: &str = "BOMCAD_STRIPE_WEBHOOK_SECRET";

pub const ENV_SQUARE_ACCESS_TOKEN: &str = "BOMCAD_SQUARE_ACCESS_TOKEN";
pub const ENV_SQUARE_LOCATION_ID: &str = "BOMCAD_SQUARE_LOCATION_ID";
pub const ENV_SQUARE_BASE_URL: &str = "BOMCAD_SQUARE_BASE_URL";

pub const ENV_SHOPIFY_WEBHOOK_SECRET: &str = "BOMCAD_SHOPIFY_WEBHOOK_SECRET";
pub const ENV_PLAID_WEBHOOK_SECRET: &str = "BOMCAD_PLAID_WEBHOOK_SECRET";

/// Mounts all Wave 3 integration and signed webhook endpoints relative to `/api/v2`.
pub fn router() -> Router<Arc<V2State>> {
    Router::new()
        .route(
            "/tenants/{tenant}/integrations/status",
            get(get_integrations_status),
        )
        .route(
            "/tenants/{tenant}/integrations/nacha",
            post(post_generate_nacha),
        )
        .route(
            "/tenants/{tenant}/integrations/nexus/evaluate",
            post(post_evaluate_nexus),
        )
        .route(
            "/tenants/{tenant}/integrations/1099/iris",
            post(post_export_1099_iris),
        )
        .route(
            "/tenants/{tenant}/integrations/payments/link",
            post(post_create_payment_link),
        )
        .route("/webhooks/stripe", post(post_webhook_stripe))
        .route("/webhooks/shopify", post(post_webhook_shopify))
        .route("/webhooks/plaid", post(post_webhook_plaid))
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn env_var_present(name: &str) -> bool {
    non_empty_env(name).is_some()
}

fn integration_not_configured(provider: &str, message: impl Into<String>) -> ApiV2Err {
    ApiV2Err {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: "INTEGRATION_NOT_CONFIGURED",
        message: message.into(),
        details: json!({ "provider": provider }),
    }
}

fn map_adapter_err(err: AdapterError) -> ApiV2Err {
    match err {
        AdapterError::NotConfigured { adapter, reason } => integration_not_configured(
            &adapter,
            format!("integration '{adapter}' is not configured: {reason}"),
        ),
        AdapterError::InvalidInput(msg) | AdapterError::ChecksumValidation(msg) => {
            ApiV2Err::validation(msg)
        }
        AdapterError::SignatureVerification(msg) => ApiV2Err::unauthorized(msg),
        AdapterError::UpstreamStatus {
            provider, status, ..
        } => ApiV2Err {
            status: StatusCode::BAD_GATEWAY,
            code: "UPSTREAM_INTEGRATION_ERROR",
            message: format!("upstream provider '{provider}' returned HTTP {status}"),
            details: json!({ "provider": provider, "upstream_status": status }),
        },
        AdapterError::InvalidResponse { provider, message } => ApiV2Err {
            status: StatusCode::BAD_GATEWAY,
            code: "UPSTREAM_INVALID_RESPONSE",
            message: format!("upstream provider '{provider}' returned invalid response: {message}"),
            details: json!({ "provider": provider }),
        },
        AdapterError::HttpTransport(_) => ApiV2Err {
            status: StatusCode::BAD_GATEWAY,
            code: "UPSTREAM_TRANSPORT_ERROR",
            message: "upstream integration transport request failed".to_string(),
            details: Value::Null,
        },
        AdapterError::Serialization(msg) => ApiV2Err::internal(msg),
        AdapterError::Domain(e) => map_erp_err_v2(e),
    }
}

// ============================================================================
// 1. GET /tenants/{tenant}/integrations/status
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct TenantIntegrationQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub download: Option<bool>,
}

pub async fn get_integrations_status(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let adapters = build_adapter_status_catalog(env_var_present);
    let configured_count = adapters.iter().filter(|a| a.configured).count();

    ok_v2(json!({
        "tenant": tenant,
        "company": company.as_str(),
        "adapter_count": adapters.len(),
        "configured_count": configured_count,
        "adapters": adapters,
    }))
}

// ============================================================================
// 2. POST /tenants/{tenant}/integrations/nacha (Human-Only!)
// ============================================================================

pub async fn post_generate_nacha(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    // Strictly human-only financial transfer batch generation (rejects agents with 403 FORBIDDEN).
    enforce_tenant_write(&principal, &company, None, Permission::PostJournal)?;

    let req: NachaFileRequest = parse_json_body(&body)?;
    let output = generate_nacha_file(&req).map_err(map_adapter_err)?;

    let wants_json = query
        .format
        .as_deref()
        .is_some_and(|f| f.eq_ignore_ascii_case("json"))
        || (query.download != Some(true)
            && headers
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|a| a.contains("application/json") && !a.contains("text/plain")));

    if wants_json {
        return ok_v2(output);
    }

    let date_stamp = req.file_creation_datetime.format("%Y%m%d");
    let filename = format!("nacha-batch-{date_stamp}.ach");
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha) = HeaderValue::from_str(&output.sha256_hex) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
    }
    if let Ok(lc) = HeaderValue::from_str(&output.line_count.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-line-count"), lc);
    }
    if let Ok(bc) = HeaderValue::from_str(&output.block_count.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-block-count"), bc);
    }
    if let Ok(ec) = HeaderValue::from_str(&output.entry_count.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-entry-count"), ec);
    }
    if let Ok(eh) = HeaderValue::from_str(&output.entry_hash.to_string()) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-entry-hash"), eh);
    }

    Ok((StatusCode::OK, resp_headers, output.content.into_bytes()).into_response())
}

// ============================================================================
// 3. POST /tenants/{tenant}/integrations/nexus/evaluate
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct NexusEvaluateApiRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<NaiveDate>,
    #[serde(default)]
    pub window: Option<NexusMeasurementWindow>,
    pub sales: Vec<StateSaleRecord>,
}

pub async fn post_evaluate_nexus(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req: NexusEvaluateApiRequest = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let as_of = req.as_of.unwrap_or_else(|| Utc::now().date_naive());
    let window = req.window.unwrap_or(NexusMeasurementWindow::Trailing12Months);
    let report = EconomicNexusTracker::evaluate(&req.sales, as_of, window)
        .map_err(map_adapter_err)?;

    ok_v2(report)
}

// ============================================================================
// 4. POST /tenants/{tenant}/integrations/1099/iris
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct Iris1099ExportApiRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default = "default_csv_format")]
    pub format: String,
    #[serde(flatten)]
    pub export: IrisExportRequest,
}

fn default_csv_format() -> String {
    "csv".to_string()
}

pub async fn post_export_1099_iris(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TenantIntegrationQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req: Iris1099ExportApiRequest = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let fmt = query
        .format
        .as_deref()
        .unwrap_or(req.format.as_str())
        .trim()
        .to_ascii_lowercase();

    let (result, content_type, ext) = match fmt.as_str() {
        "csv" => (
            export_iris_1099_csv(&req.export).map_err(map_adapter_err)?,
            "text/csv; charset=utf-8",
            "csv",
        ),
        "xml" => (
            export_iris_1099_xml(&req.export).map_err(map_adapter_err)?,
            "application/xml; charset=utf-8",
            "xml",
        ),
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported IRIS 1099 export format '{other}'; expected 'csv' or 'xml'"
            )));
        }
    };

    if query.download == Some(true) {
        let filename = format!("iris-1099-{}.{ext}", result.tax_year);
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
            resp_headers.insert(header::CONTENT_DISPOSITION, cd);
        }
        if let Ok(sha) = HeaderValue::from_str(&result.sha256_hex) {
            resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
        }
        return Ok((StatusCode::OK, resp_headers, result.content.into_bytes()).into_response());
    }

    ok_v2(result)
}

// ============================================================================
// 5. POST /tenants/{tenant}/integrations/payments/link (Fail-Closed 422!)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CreatePaymentLinkApiRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub provider: String,
    #[serde(flatten)]
    pub request: PaymentLinkRequest,
}

pub async fn post_create_payment_link(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let req: CreatePaymentLinkApiRequest = parse_json_body(&body)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::PostInvoice)?;

    let provider = req.provider.trim().to_ascii_lowercase();
    let link = match provider.as_str() {
        "stripe" => {
            let Some(secret_key) = non_empty_env(ENV_STRIPE_SECRET_KEY) else {
                return Err(integration_not_configured(
                    "stripe",
                    "Stripe payment integration is not configured (set BOMCAD_STRIPE_SECRET_KEY); refusing to generate placeholder checkout links",
                ));
            };
            let base_url = non_empty_env(ENV_STRIPE_BASE_URL)
                .unwrap_or_else(|| STRIPE_PRODUCTION_BASE_URL.to_string());
            let adapter = StripeAdapter::new(StripeConfig::new(base_url, secret_key))
                .map_err(map_adapter_err)?;
            adapter
                .create_payment_link(&req.request)
                .await
                .map_err(map_adapter_err)?
        }
        "square" => {
            let (Some(access_token), Some(location_id)) = (
                non_empty_env(ENV_SQUARE_ACCESS_TOKEN),
                non_empty_env(ENV_SQUARE_LOCATION_ID),
            ) else {
                return Err(integration_not_configured(
                    "square",
                    "Square payment integration is not configured (set BOMCAD_SQUARE_ACCESS_TOKEN and BOMCAD_SQUARE_LOCATION_ID); refusing to generate placeholder checkout links",
                ));
            };
            let base_url = non_empty_env(ENV_SQUARE_BASE_URL)
                .unwrap_or_else(|| SQUARE_PRODUCTION_BASE_URL.to_string());
            let adapter =
                SquareAdapter::new(SquareConfig::new(base_url, access_token, location_id))
                    .map_err(map_adapter_err)?;
            adapter
                .create_payment_link(&req.request)
                .await
                .map_err(map_adapter_err)?
        }
        other => {
            return Err(ApiV2Err::validation(format!(
                "unsupported payment link provider '{other}'; expected 'stripe' or 'square'"
            )));
        }
    };

    created_v2(link)
}

// ============================================================================
// 6. Signed Webhook Receivers (`POST /webhooks/{stripe,shopify,plaid}`)
// ============================================================================

fn extract_header_str<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, ApiV2Err> {
    headers
        .get(name)
        .ok_or_else(|| ApiV2Err::unauthorized(format!("missing required {name} signature header")))?
        .to_str()
        .map_err(|_| ApiV2Err::unauthorized(format!("malformed {name} signature header")))
}

fn verify_and_ack_stripe_webhook(
    secret: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> ApiV2Result {
    let secret = secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::unauthorized("Stripe webhook signing secret is not configured")
        })?;
    let sig_header = extract_header_str(headers, "stripe-signature")?;
    let verified = verify_stripe_signature(
        secret,
        sig_header,
        body,
        now_unix,
        DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS,
    )
    .map_err(map_adapter_err)?;
    let event: Value = parse_json_body(body)?;

    ok_v2(json!({
        "received": true,
        "verified": true,
        "provider": "stripe",
        "event_id": event.get("id").and_then(Value::as_str),
        "event_type": event.get("type").and_then(Value::as_str),
        "signature_timestamp": verified.timestamp,
    }))
}

fn verify_and_ack_shopify_webhook(
    secret: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
) -> ApiV2Result {
    let secret = secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::unauthorized("Shopify webhook signing secret is not configured")
        })?;
    let hmac_header = extract_header_str(headers, "x-shopify-hmac-sha256")?;
    verify_shopify_webhook(secret, hmac_header, body).map_err(map_adapter_err)?;
    let event: Value = parse_json_body(body)?;
    let topic = headers
        .get("x-shopify-topic")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    ok_v2(json!({
        "received": true,
        "verified": true,
        "provider": "shopify",
        "topic": topic,
        "event_id": event.get("id"),
    }))
}

fn verify_and_ack_plaid_webhook(
    secret: Option<&str>,
    headers: &HeaderMap,
    body: &[u8],
    now_unix: i64,
) -> ApiV2Result {
    let secret = secret
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiV2Err::unauthorized("Plaid webhook signing secret is not configured"))?;
    let verification_header = extract_header_str(headers, "plaid-verification")?;
    let verified =
        verify_plaid_webhook(secret, verification_header, body, now_unix, 300)
            .map_err(map_adapter_err)?;
    let event: Value = parse_json_body(body)?;

    ok_v2(json!({
        "received": true,
        "verified": true,
        "provider": "plaid",
        "webhook_type": event.get("webhook_type").and_then(Value::as_str),
        "webhook_code": event.get("webhook_code").and_then(Value::as_str),
        "scheme": verified.scheme,
    }))
}

pub async fn post_webhook_stripe(headers: HeaderMap, body: Bytes) -> ApiV2Result {
    let secret = non_empty_env(ENV_STRIPE_WEBHOOK_SECRET);
    verify_and_ack_stripe_webhook(secret.as_deref(), &headers, &body, Utc::now().timestamp())
}

pub async fn post_webhook_shopify(headers: HeaderMap, body: Bytes) -> ApiV2Result {
    let secret = non_empty_env(ENV_SHOPIFY_WEBHOOK_SECRET);
    verify_and_ack_shopify_webhook(secret.as_deref(), &headers, &body)
}

pub async fn post_webhook_plaid(headers: HeaderMap, body: Bytes) -> ApiV2Result {
    let secret = non_empty_env(ENV_PLAID_WEBHOOK_SECRET);
    verify_and_ack_plaid_webhook(secret.as_deref(), &headers, &body, Utc::now().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use bomcad_integrations::adapters::banking::sign_plaid_verification_jwt;
    use bomcad_integrations::adapters::commerce_shipping_comms::sign_shopify_webhook;
    use bomcad_integrations::adapters::payments::sign_stripe_webhook;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn setup_tenant_app() -> (Router, String, String) {
        let state = Arc::new(V2State::open_in_temp(3480).expect("temp v2 state"));
        let loopback = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(state);

        // Create tenant via loopback bearer token
        let create_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/tenants")
            .header(header::AUTHORIZATION, format!("Bearer {loopback}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "slug": "acme-int",
                    "legal_name": "Acme Integrations LLC"
                }))
                .unwrap(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(create_req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // Create read-only agent token scoped to acme-int
        let tok_req = Request::builder()
            .method(Method::POST)
            .uri("/api/v2/auth/tokens")
            .header(header::AUTHORIZATION, format!("Bearer {loopback}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json!({
                    "tenant_slug": "acme-int",
                    "label": "bot-reader",
                    "is_agent": true
                }))
                .unwrap(),
            ))
            .unwrap();
        let tok_resp = app.clone().oneshot(tok_req).await.unwrap();
        assert_eq!(tok_resp.status(), StatusCode::CREATED);
        let tok_bytes = to_bytes(tok_resp.into_body(), usize::MAX).await.unwrap();
        let tok_json: Value = serde_json::from_slice(&tok_bytes).unwrap();
        let agent_token = tok_json["data"]["token"].as_str().unwrap().to_string();

        (app, loopback, agent_token)
    }

    #[tokio::test]
    async fn integrations_routes_enforce_auth_human_only_nacha_nexus_iris_and_fail_closed_payments() {
        let (app, owner_tok, agent_tok) = setup_tenant_app().await;

        // 1. Anonymous GET status fails closed 401
        let anon = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/acme-int/integrations/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);

        // 2. Authenticated GET status returns all 23 adapters with ZERO secrets
        let st_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v2/tenants/acme-int/integrations/status")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(st_resp.status(), StatusCode::OK);
        let st_bytes = to_bytes(st_resp.into_body(), usize::MAX).await.unwrap();
        let st_val: Value = serde_json::from_slice(&st_bytes).unwrap();
        assert_eq!(st_val["ok"], true);
        assert!(st_val["data"]["adapter_count"].as_u64().unwrap() >= 20);

        // 3. NACHA batch generation: agent rejected 403, human gets downloadable 94-char file
        let nacha_body = json!({
            "immediate_destination": "021000021",
            "immediate_origin": "1234567890",
            "immediate_destination_name": "JPMORGAN CHASE",
            "immediate_origin_name": "ACME INTEGRATIONS",
            "file_creation_datetime": "2026-06-25T14:30:00",
            "file_id_modifier": "A",
            "batches": [
                {
                    "sec_code": "CCD",
                    "company_name": "ACME INT LLC",
                    "company_id": "1471234567",
                    "company_entry_description": "VENDORPMT",
                    "effective_entry_date": "2026-06-26",
                    "originating_dfi_id": "021000021",
                    "entries": [
                        {
                            "transaction_code": "checking_credit",
                            "receiving_dfi_routing": "121000358",
                            "dfi_account_number": "9988776655",
                            "amount": "500.00",
                            "individual_id": "V-001",
                            "individual_name": "STEEL SUPPLY CO"
                        }
                    ]
                }
            ]
        });

        let agent_nacha = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/nacha")
                    .header(header::AUTHORIZATION, format!("Bearer {agent_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&nacha_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(agent_nacha.status(), StatusCode::FORBIDDEN);

        let human_nacha = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/nacha")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&nacha_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(human_nacha.status(), StatusCode::OK);
        assert!(
            human_nacha
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .contains(".ach")
        );
        let nacha_text =
            String::from_utf8(to_bytes(human_nacha.into_body(), usize::MAX).await.unwrap().to_vec())
                .unwrap();
        let lines: Vec<&str> = nacha_text.lines().collect();
        assert_eq!(lines.len(), 10);
        assert!(lines.iter().all(|l| l.len() == 94));

        // 4. Economic Nexus 50-state evaluation
        let nexus_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/nexus/evaluate")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "as_of": "2026-06-30",
                            "sales": [
                                { "state": "TX", "date": "2026-05-01", "amount": "550000.00", "transaction_count": 20 },
                                { "state": "CA", "date": "2026-05-01", "amount": "425000.00", "transaction_count": 10 }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nexus_resp.status(), StatusCode::OK);
        let nexus_json: Value =
            serde_json::from_slice(&to_bytes(nexus_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(nexus_json["data"]["states_evaluated"], 51);
        assert_eq!(nexus_json["data"]["exceeded_states"], json!(["TX"]));
        assert_eq!(nexus_json["data"]["approaching_states"], json!(["CA"]));

        // 5. IRS 1099 IRIS XML export
        let iris_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/acme-int/integrations/1099/iris")
                    .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "format": "xml",
                            "tax_year": 2026,
                            "payer": {
                                "legal_name": "Acme Integrations LLC",
                                "tin": "47-1234567",
                                "street": "100 Main St",
                                "city": "Omaha",
                                "state": "NE",
                                "postal_code": "68102"
                            },
                            "recipients": [
                                {
                                    "vendor_id": "V-1",
                                    "legal_name": "Midwest Fab",
                                    "tin": "123-45-6789",
                                    "street": "200 Oak St",
                                    "city": "Omaha",
                                    "state": "NE",
                                    "postal_code": "68102",
                                    "payments": [
                                        {
                                            "payment_id": "P1",
                                            "date": "2026-03-01",
                                            "amount": "1500.00",
                                            "method": "ach",
                                            "form_type": "form1099_nec"
                                        }
                                    ]
                                }
                            ]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(iris_resp.status(), StatusCode::OK);
        let iris_json: Value =
            serde_json::from_slice(&to_bytes(iris_resp.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(iris_json["data"]["format"], "xml");
        assert_eq!(iris_json["data"]["reportable_count"], 1);
        assert!(
            iris_json["data"]["content"]
                .as_str()
                .unwrap()
                .contains("<NonemployeeCompAmt>1500.00</NonemployeeCompAmt>")
        );

        // 6. Payment link fails closed 422 INTEGRATION_NOT_CONFIGURED (NEVER checkout.sandbox.local!)
        if non_empty_env(ENV_STRIPE_SECRET_KEY).is_none() {
            let pay_resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/v2/tenants/acme-int/integrations/payments/link")
                        .header(header::AUTHORIZATION, format!("Bearer {owner_tok}"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&json!({
                                "provider": "stripe",
                                "invoice_id": "INV-99",
                                "description": "Machined Shaft",
                                "amount": "125.00",
                                "currency": "USD",
                                "success_url": "https://acme.example/paid",
                                "cancel_url": "https://acme.example/cancel",
                                "idempotency_key": "idem-99"
                            }))
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(pay_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let pay_json: Value =
                serde_json::from_slice(&to_bytes(pay_resp.into_body(), usize::MAX).await.unwrap())
                    .unwrap();
            assert_eq!(pay_json["error"]["code"], "INTEGRATION_NOT_CONFIGURED");
            assert!(!pay_json.to_string().contains("checkout.sandbox.local"));
        }

        // 7. Signed webhook routes fail closed 401 on missing/bad signatures
        for path in ["/api/v2/webhooks/stripe", "/api/v2/webhooks/shopify", "/api/v2/webhooks/plaid"] {
            let wh = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(path)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(r#"{"id":"evt_unsigned"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(wh.status(), StatusCode::UNAUTHORIZED, "{path} must fail closed 401");
        }
    }

    #[test]
    fn signed_webhook_verifiers_accept_valid_hmac_and_reject_bad_signatures() {
        let now = 1_750_000_000i64;

        // Stripe
        let stripe_body = br#"{"id":"evt_1","type":"checkout.session.completed"}"#;
        let stripe_sig = sign_stripe_webhook("whsec_stripe_1", now - 5, stripe_body).unwrap();
        let mut h = HeaderMap::new();
        h.insert("stripe-signature", HeaderValue::from_str(&stripe_sig).unwrap());
        assert!(verify_and_ack_stripe_webhook(Some("whsec_stripe_1"), &h, stripe_body, now).is_ok());
        assert_eq!(
            verify_and_ack_stripe_webhook(Some("whsec_wrong"), &h, stripe_body, now)
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );

        // Shopify
        let shop_body = br#"{"id":12345}"#;
        let shop_sig = sign_shopify_webhook("shpss_1", shop_body).unwrap();
        let mut h_shop = HeaderMap::new();
        h_shop.insert(
            "x-shopify-hmac-sha256",
            HeaderValue::from_str(&shop_sig).unwrap(),
        );
        assert!(verify_and_ack_shopify_webhook(Some("shpss_1"), &h_shop, shop_body).is_ok());
        assert_eq!(
            verify_and_ack_shopify_webhook(Some("shpss_1"), &h_shop, b"{}")
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );

        // Plaid
        let plaid_body = br#"{"webhook_type":"TRANSACTIONS","webhook_code":"DEFAULT_UPDATE"}"#;
        let plaid_jwt = sign_plaid_verification_jwt("plaid_sec_1", plaid_body, now - 5).unwrap();
        let mut h_plaid = HeaderMap::new();
        h_plaid.insert(
            "plaid-verification",
            HeaderValue::from_str(&plaid_jwt).unwrap(),
        );
        assert!(verify_and_ack_plaid_webhook(Some("plaid_sec_1"), &h_plaid, plaid_body, now).is_ok());
        assert_eq!(
            verify_and_ack_plaid_webhook(Some("plaid_sec_1"), &h_plaid, b"{}", now)
                .unwrap_err()
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
}
