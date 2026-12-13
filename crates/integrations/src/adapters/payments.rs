//! Live async HTTP payment rail adapters (**Stripe Connect / Checkout / AutoPay**,
//! **Square Online Checkout**) and a real 94-character **ACH NACHA** file generator.
//!
//! Hard invariants:
//! - NEVER produces or accepts fake `checkout.sandbox.local` URLs.
//! - Stripe webhooks verify `Stripe-Signature` (`t=...,v1=...`) via constant-time HMAC-SHA256
//!   with explicit replay-window enforcement.
//! - Square tips ALWAYS carry GL routing account `2250` (`CREW_TIPS_PAYABLE`).
//! - ACH NACHA generator strictly validates 9-digit ABA routing Mod-10 checksums, emits exact
//!   94-character ASCII records (`1`, `5`, `6`, `8`, `9`), and pads files to 10-line blocks with `9999...`.

use std::collections::BTreeMap;

use bomcad_erp_core::accounts;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::adapters::{
    AdapterError, AdapterResult, BoxFuture, DEFAULT_HTTP_TIMEOUT_SECS, build_http_client,
    cents_to_decimal, decimal_to_cents, ensure_success_json, form_urlencode, hmac_sha256_base64,
    hmac_sha256_hex, normalize_base_url, reject_fake_checkout_url, require_secret, sha256_hex,
    verify_hmac_sha256_base64, verify_hmac_sha256_hex,
};

/// Official Stripe production API base URL.
pub const STRIPE_PRODUCTION_BASE_URL: &str = "https://api.stripe.com";
/// Official Square production API base URL.
pub const SQUARE_PRODUCTION_BASE_URL: &str = "https://connect.squareup.com";
/// Default replay-window tolerance (5 minutes) for Stripe webhook signatures.
pub const DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS: i64 = 300;
/// Standard NACHA record width in ASCII characters.
pub const NACHA_RECORD_LEN: usize = 94;
/// Standard NACHA blocking factor (lines per block).
pub const NACHA_BLOCKING_FACTOR: usize = 10;

/// Request to create a hosted customer payment link / checkout session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentLinkRequest {
    pub invoice_id: String,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default = "default_usd")]
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_email: Option<String>,
    pub success_url: String,
    pub cancel_url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub tip_amount: Option<Decimal>,
    /// Optional Stripe Connect connected account ID (`Stripe-Account` header).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_account_id: Option<String>,
    /// Optional Stripe Connect platform application fee amount.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub application_fee_amount: Option<Decimal>,
    pub idempotency_key: String,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

fn default_usd() -> String {
    "USD".to_string()
}

/// Live hosted checkout link created by a payment processor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentLinkResponse {
    pub provider: String,
    pub session_id: String,
    pub checkout_url: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tip_amount: Decimal,
    /// When `tip_amount > 0`, ALWAYS set to `"2250"` (`CREW_TIPS_PAYABLE`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_account: Option<String>,
    pub currency: String,
    pub status: String,
}

/// Async trait implemented by payment rail providers (Stripe, Square).
pub trait PaymentRailAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn create_payment_link<'a>(
        &'a self,
        req: &'a PaymentLinkRequest,
    ) -> BoxFuture<'a, AdapterResult<PaymentLinkResponse>>;
}

// ============================================================================
// Stripe Connect, Checkout, AutoPay & Balance/Payouts Adapter
// ============================================================================

/// Configuration for [`StripeAdapter`].
#[derive(Debug, Clone)]
pub struct StripeConfig {
    pub base_url: String,
    pub secret_key: String,
    pub webhook_secret: Option<String>,
    pub timeout_secs: u64,
}

impl StripeConfig {
    pub fn new(base_url: impl Into<String>, secret_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            secret_key: secret_key.into(),
            webhook_secret: None,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }

    pub fn with_webhook_secret(mut self, secret: impl Into<String>) -> Self {
        self.webhook_secret = Some(secret.into());
        self
    }
}

/// Request to create an off-session AutoPay `SetupIntent` on Stripe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoPaySetupRequest {
    pub customer_id: String,
    #[serde(default = "default_autopay_methods")]
    pub payment_method_types: Vec<String>,
    #[serde(default = "default_off_session")]
    pub usage: String,
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_account_id: Option<String>,
}

fn default_autopay_methods() -> Vec<String> {
    vec!["card".to_string(), "us_bank_account".to_string()]
}

fn default_off_session() -> String {
    "off_session".to_string()
}

/// Response from Stripe `POST /v1/setup_intents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoPaySetupResponse {
    pub setup_intent_id: String,
    pub client_secret: String,
    pub status: String,
    pub customer_id: String,
}

/// Request to execute an off-session AutoPay `PaymentIntent` charge on Stripe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OffSessionChargeRequest {
    pub customer_id: String,
    pub payment_method_id: String,
    pub invoice_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default = "default_usd")]
    pub currency: String,
    pub idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_account_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub application_fee_amount: Option<Decimal>,
}

/// Response from Stripe `POST /v1/payment_intents` off-session charge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffSessionChargeResponse {
    pub payment_intent_id: String,
    pub status: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: String,
}

/// Normalized processor balance transaction (supports negative net amounts for refunds/disputes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessorBalanceTransaction {
    pub id: String,
    pub kind: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub fee: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net: Decimal,
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_on: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Normalized processor payout (explicitly preserves negative net payouts/clawbacks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessorPayout {
    pub payout_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: String,
    pub arrival_date: NaiveDate,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// Live async HTTP adapter for Stripe Connect, Checkout Sessions, AutoPay, Balance Transactions & Payouts.
#[derive(Debug, Clone)]
pub struct StripeAdapter {
    client: reqwest::Client,
    base_url: String,
    secret_key: String,
}

impl StripeAdapter {
    pub fn new(config: StripeConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "stripe")?;
        let secret_key = require_secret(&config.secret_key, "stripe", "secret_key")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            secret_key,
        })
    }

    fn apply_headers(
        &self,
        mut req: reqwest::RequestBuilder,
        idempotency_key: Option<&str>,
        connected_account_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        req = req.bearer_auth(&self.secret_key);
        if let Some(idem) = idempotency_key.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("Idempotency-Key", idem);
        }
        if let Some(acct) = connected_account_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.header("Stripe-Account", acct);
        }
        req
    }

    /// Creates a Stripe AutoPay `SetupIntent` (`POST /v1/setup_intents`) for off-session billing.
    pub async fn create_autopay_setup_intent(
        &self,
        req: &AutoPaySetupRequest,
    ) -> AdapterResult<AutoPaySetupResponse> {
        if req.customer_id.trim().is_empty() {
            return Err(AdapterError::InvalidInput(
                "Stripe SetupIntent requires non-empty customer_id".to_string(),
            ));
        }
        let mut form: Vec<(String, String)> = vec![
            ("customer".to_string(), req.customer_id.clone()),
            ("usage".to_string(), req.usage.clone()),
        ];
        for (idx, method) in req.payment_method_types.iter().enumerate() {
            form.push((format!("payment_method_types[{idx}]"), method.clone()));
        }

        let resp = self
            .apply_headers(
                self.client
                    .post(format!("{}/v1/setup_intents", self.base_url))
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(form_urlencode(&form)),
                Some(&req.idempotency_key),
                req.connected_account_id.as_deref(),
            )
            .send()
            .await?;

        let raw: StripeSetupIntentRaw = ensure_success_json("stripe", resp).await?;
        Ok(AutoPaySetupResponse {
            setup_intent_id: raw.id,
            client_secret: raw.client_secret,
            status: raw.status,
            customer_id: raw.customer.unwrap_or_else(|| req.customer_id.clone()),
        })
    }

    /// Charges a saved AutoPay payment method off-session (`POST /v1/payment_intents`).
    pub async fn charge_off_session(
        &self,
        req: &OffSessionChargeRequest,
    ) -> AdapterResult<OffSessionChargeResponse> {
        if req.amount <= Decimal::ZERO {
            return Err(AdapterError::InvalidInput(
                "off-session charge amount must be strictly positive".to_string(),
            ));
        }
        let amount_cents = decimal_to_cents(req.amount)?;
        let ccy = req.currency.trim().to_ascii_lowercase();
        let mut form: Vec<(String, String)> = vec![
            ("amount".to_string(), amount_cents.to_string()),
            ("currency".to_string(), ccy.clone()),
            ("customer".to_string(), req.customer_id.clone()),
            ("payment_method".to_string(), req.payment_method_id.clone()),
            ("off_session".to_string(), "true".to_string()),
            ("confirm".to_string(), "true".to_string()),
            ("metadata[invoice_id]".to_string(), req.invoice_id.clone()),
        ];
        if let Some(fee) = req.application_fee_amount
            && fee > Decimal::ZERO
        {
            form.push((
                "application_fee_amount".to_string(),
                decimal_to_cents(fee)?.to_string(),
            ));
        }

        let resp = self
            .apply_headers(
                self.client
                    .post(format!("{}/v1/payment_intents", self.base_url))
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(form_urlencode(&form)),
                Some(&req.idempotency_key),
                req.connected_account_id.as_deref(),
            )
            .send()
            .await?;

        let raw: StripePaymentIntentRaw = ensure_success_json("stripe", resp).await?;
        Ok(OffSessionChargeResponse {
            payment_intent_id: raw.id,
            status: raw.status,
            amount: cents_to_decimal(raw.amount),
            currency: raw.currency.to_ascii_uppercase(),
        })
    }

    /// Fetches Stripe balance transactions (`GET /v1/balance_transactions`), preserving signed
    /// negative net amounts (refunds, chargebacks, and payout clawbacks).
    pub async fn list_balance_transactions(
        &self,
        payout_id: Option<&str>,
        limit: Option<u32>,
        connected_account_id: Option<&str>,
    ) -> AdapterResult<Vec<ProcessorBalanceTransaction>> {
        let mut url = format!("{}/v1/balance_transactions", self.base_url);
        let mut qs = Vec::new();
        if let Some(pid) = payout_id.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("payout={pid}"));
        }
        if let Some(lim) = limit {
            qs.push(format!("limit={lim}"));
        }
        if !qs.is_empty() {
            url.push('?');
            url.push_str(&qs.join("&"));
        }

        let resp = self
            .apply_headers(self.client.get(url), None, connected_account_id)
            .send()
            .await?;
        let raw: StripeListRaw<StripeBalanceTxnRaw> = ensure_success_json("stripe", resp).await?;
        let mut out = Vec::with_capacity(raw.data.len());
        for item in raw.data {
            let available_on = item
                .available_on
                .and_then(|ts| DateTime::<Utc>::from_timestamp(ts, 0))
                .map(|dt| dt.date_naive());
            out.push(ProcessorBalanceTransaction {
                id: item.id,
                kind: item.kind,
                amount: cents_to_decimal(item.amount),
                fee: cents_to_decimal(item.fee),
                net: cents_to_decimal(item.net),
                currency: item.currency.to_ascii_uppercase(),
                available_on,
                description: item.description,
            });
        }
        Ok(out)
    }

    /// Fetches Stripe payouts (`GET /v1/payouts`), preserving negative net payouts/clawbacks.
    pub async fn list_payouts(
        &self,
        limit: Option<u32>,
        connected_account_id: Option<&str>,
    ) -> AdapterResult<Vec<ProcessorPayout>> {
        let mut url = format!("{}/v1/payouts", self.base_url);
        if let Some(lim) = limit {
            url.push_str(&format!("?limit={lim}"));
        }
        let resp = self
            .apply_headers(self.client.get(url), None, connected_account_id)
            .send()
            .await?;
        let raw: StripeListRaw<StripePayoutRaw> = ensure_success_json("stripe", resp).await?;
        let mut out = Vec::with_capacity(raw.data.len());
        for item in raw.data {
            let arrival_date = DateTime::<Utc>::from_timestamp(item.arrival_date, 0)
                .map(|dt| dt.date_naive())
                .ok_or_else(|| AdapterError::InvalidResponse {
                    provider: "stripe".to_string(),
                    message: format!("invalid payout arrival_date timestamp {}", item.arrival_date),
                })?;
            out.push(ProcessorPayout {
                payout_id: item.id,
                amount: cents_to_decimal(item.amount),
                currency: item.currency.to_ascii_uppercase(),
                arrival_date,
                status: item.status,
                method: item.method,
            });
        }
        Ok(out)
    }
}

#[derive(Debug, Deserialize)]
struct StripeCheckoutSessionRaw {
    id: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StripeSetupIntentRaw {
    id: String,
    client_secret: String,
    status: String,
    #[serde(default)]
    customer: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StripePaymentIntentRaw {
    id: String,
    status: String,
    amount: i64,
    currency: String,
}

#[derive(Debug, Deserialize)]
struct StripeListRaw<T> {
    data: Vec<T>,
}

#[derive(Debug, Deserialize)]
struct StripeBalanceTxnRaw {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    amount: i64,
    fee: i64,
    net: i64,
    currency: String,
    #[serde(default)]
    available_on: Option<i64>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StripePayoutRaw {
    id: String,
    amount: i64,
    currency: String,
    arrival_date: i64,
    status: String,
    #[serde(default)]
    method: Option<String>,
}

impl PaymentRailAdapter for StripeAdapter {
    fn provider_name(&self) -> &'static str {
        "stripe"
    }

    fn create_payment_link<'a>(
        &'a self,
        req: &'a PaymentLinkRequest,
    ) -> BoxFuture<'a, AdapterResult<PaymentLinkResponse>> {
        Box::pin(async move {
            if req.amount <= Decimal::ZERO {
                return Err(AdapterError::InvalidInput(
                    "Stripe Checkout session amount must be strictly positive".to_string(),
                ));
            }
            let tip = req.tip_amount.unwrap_or(Decimal::ZERO);
            if tip < Decimal::ZERO {
                return Err(AdapterError::InvalidInput(
                    "tip_amount must not be negative".to_string(),
                ));
            }
            let unit_cents = decimal_to_cents(req.amount)?;
            let ccy = req.currency.trim().to_ascii_lowercase();

            let mut form: Vec<(String, String)> = vec![
                ("mode".to_string(), "payment".to_string()),
                ("success_url".to_string(), req.success_url.clone()),
                ("cancel_url".to_string(), req.cancel_url.clone()),
                ("client_reference_id".to_string(), req.invoice_id.clone()),
                (
                    "line_items[0][price_data][currency]".to_string(),
                    ccy.clone(),
                ),
                (
                    "line_items[0][price_data][unit_amount]".to_string(),
                    unit_cents.to_string(),
                ),
                (
                    "line_items[0][price_data][product_data][name]".to_string(),
                    req.description.clone(),
                ),
                ("line_items[0][quantity]".to_string(), "1".to_string()),
                ("metadata[invoice_id]".to_string(), req.invoice_id.clone()),
            ];

            if tip > Decimal::ZERO {
                let tip_cents = decimal_to_cents(tip)?;
                form.push((
                    "line_items[1][price_data][currency]".to_string(),
                    ccy.clone(),
                ));
                form.push((
                    "line_items[1][price_data][unit_amount]".to_string(),
                    tip_cents.to_string(),
                ));
                form.push((
                    "line_items[1][price_data][product_data][name]".to_string(),
                    "Crew Tip (GL 2250)".to_string(),
                ));
                form.push(("line_items[1][quantity]".to_string(), "1".to_string()));
                form.push((
                    "metadata[tip_account]".to_string(),
                    accounts::CREW_TIPS_PAYABLE.to_string(),
                ));
            }

            if let Some(ref email) = req.customer_email
                && !email.trim().is_empty()
            {
                form.push(("customer_email".to_string(), email.trim().to_string()));
            }
            if let Some(fee) = req.application_fee_amount
                && fee > Decimal::ZERO
            {
                form.push((
                    "payment_intent_data[application_fee_amount]".to_string(),
                    decimal_to_cents(fee)?.to_string(),
                ));
            }
            for (k, v) in &req.metadata {
                form.push((format!("metadata[{k}]"), v.clone()));
            }

            let resp = self
                .apply_headers(
                    self.client
                        .post(format!("{}/v1/checkout/sessions", self.base_url))
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .body(form_urlencode(&form)),
                    Some(&req.idempotency_key),
                    req.connected_account_id.as_deref(),
                )
                .send()
                .await?;

            let raw: StripeCheckoutSessionRaw = ensure_success_json("stripe", resp).await?;
            let url = reject_fake_checkout_url("stripe", raw.url.as_deref().unwrap_or(""))?;

            Ok(PaymentLinkResponse {
                provider: "stripe".to_string(),
                session_id: raw.id,
                checkout_url: url,
                amount: req.amount,
                tip_amount: tip,
                tip_account: if tip > Decimal::ZERO {
                    Some(accounts::CREW_TIPS_PAYABLE.to_string())
                } else {
                    None
                },
                currency: req.currency.to_ascii_uppercase(),
                status: raw.status.unwrap_or_else(|| "open".to_string()),
            })
        })
    }
}

/// Verified metadata extracted from a valid `Stripe-Signature` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripeSignatureVerification {
    pub timestamp: i64,
    pub matched_signatures: usize,
}

/// Builds a valid `Stripe-Signature: t=...,v1=...` header value for a webhook payload.
pub fn sign_stripe_webhook(
    webhook_secret: &str,
    timestamp_unix: i64,
    payload: &[u8],
) -> AdapterResult<String> {
    let mut signed = Vec::with_capacity(24 + payload.len());
    signed.extend_from_slice(timestamp_unix.to_string().as_bytes());
    signed.push(b'.');
    signed.extend_from_slice(payload);
    let sig_hex = hmac_sha256_hex(webhook_secret.as_bytes(), &signed)?;
    Ok(format!("t={timestamp_unix},v1={sig_hex}"))
}

/// Verifies a `Stripe-Signature` (`t=<unix>,v1=<hex>`) header using constant-time HMAC-SHA256
/// and strict replay-window validation.
pub fn verify_stripe_signature(
    webhook_secret: &str,
    signature_header: &str,
    payload: &[u8],
    now_unix: i64,
    tolerance_secs: i64,
) -> AdapterResult<StripeSignatureVerification> {
    if webhook_secret.trim().is_empty() {
        return Err(AdapterError::SignatureVerification(
            "Stripe webhook secret is not configured".to_string(),
        ));
    }
    let trimmed = signature_header.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "missing Stripe-Signature header".to_string(),
        ));
    }

    let mut timestamp: Option<i64> = None;
    let mut v1_sigs: Vec<&str> = Vec::new();
    for segment in trimmed.split(',') {
        let Some((k, v)) = segment.trim().split_once('=') else {
            continue;
        };
        match k.trim() {
            "t" => {
                timestamp = Some(v.trim().parse::<i64>().map_err(|_| {
                    AdapterError::SignatureVerification(
                        "Stripe-Signature contains non-numeric 't' timestamp".to_string(),
                    )
                })?);
            }
            "v1" => v1_sigs.push(v.trim()),
            _ => {}
        }
    }

    let ts = timestamp.ok_or_else(|| {
        AdapterError::SignatureVerification(
            "Stripe-Signature header missing 't=' timestamp".to_string(),
        )
    })?;
    if v1_sigs.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "Stripe-Signature header missing 'v1=' signature".to_string(),
        ));
    }
    if (now_unix - ts).abs() > tolerance_secs {
        return Err(AdapterError::SignatureVerification(format!(
            "Stripe-Signature timestamp outside {tolerance_secs}s replay window"
        )));
    }

    let mut signed = Vec::with_capacity(24 + payload.len());
    signed.extend_from_slice(ts.to_string().as_bytes());
    signed.push(b'.');
    signed.extend_from_slice(payload);

    let mut matched = 0usize;
    for sig in v1_sigs {
        if verify_hmac_sha256_hex(webhook_secret.as_bytes(), &signed, sig).is_ok() {
            matched += 1;
        }
    }
    if matched == 0 {
        return Err(AdapterError::SignatureVerification(
            "Stripe-Signature v1 HMAC-SHA256 verification failed".to_string(),
        ));
    }

    Ok(StripeSignatureVerification {
        timestamp: ts,
        matched_signatures: matched,
    })
}

// ============================================================================
// Square Online Checkout Adapter
// ============================================================================

/// Configuration for [`SquareAdapter`].
#[derive(Debug, Clone)]
pub struct SquareConfig {
    pub base_url: String,
    pub access_token: String,
    pub location_id: String,
    pub webhook_signature_key: Option<String>,
    pub webhook_notification_url: Option<String>,
    pub timeout_secs: u64,
}

impl SquareConfig {
    pub fn new(
        base_url: impl Into<String>,
        access_token: impl Into<String>,
        location_id: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            access_token: access_token.into(),
            location_id: location_id.into(),
            webhook_signature_key: None,
            webhook_notification_url: None,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Square Online Checkout (`POST /v2/online-checkout/payment-links`).
///
/// Tip lines ALWAYS route explicitly to GL account `2250` (`CREW_TIPS_PAYABLE`).
#[derive(Debug, Clone)]
pub struct SquareAdapter {
    client: reqwest::Client,
    base_url: String,
    access_token: String,
    location_id: String,
}

impl SquareAdapter {
    pub fn new(config: SquareConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "square")?;
        let access_token =
            require_secret(&config.access_token, "square", "access_token")?.to_string();
        let location_id =
            require_secret(&config.location_id, "square", "location_id")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            access_token,
            location_id,
        })
    }
}

#[derive(Debug, Deserialize)]
struct SquarePaymentLinkApiResponse {
    payment_link: SquarePaymentLinkRaw,
}

#[derive(Debug, Deserialize)]
struct SquarePaymentLinkRaw {
    id: String,
    url: String,
    #[serde(default)]
    order_id: Option<String>,
}

impl PaymentRailAdapter for SquareAdapter {
    fn provider_name(&self) -> &'static str {
        "square"
    }

    fn create_payment_link<'a>(
        &'a self,
        req: &'a PaymentLinkRequest,
    ) -> BoxFuture<'a, AdapterResult<PaymentLinkResponse>> {
        Box::pin(async move {
            if req.amount <= Decimal::ZERO {
                return Err(AdapterError::InvalidInput(
                    "Square payment link amount must be strictly positive".to_string(),
                ));
            }
            let tip = req.tip_amount.unwrap_or(Decimal::ZERO);
            if tip < Decimal::ZERO {
                return Err(AdapterError::InvalidInput(
                    "tip_amount must not be negative".to_string(),
                ));
            }
            let ccy = req.currency.trim().to_ascii_uppercase();
            let amount_cents = decimal_to_cents(req.amount)?;

            let mut line_items = vec![serde_json::json!({
                "name": req.description,
                "quantity": "1",
                "base_price_money": {
                    "amount": amount_cents,
                    "currency": ccy,
                }
            })];

            let tip_account = if tip > Decimal::ZERO {
                let tip_cents = decimal_to_cents(tip)?;
                line_items.push(serde_json::json!({
                    "name": "Crew Tip",
                    "quantity": "1",
                    "base_price_money": {
                        "amount": tip_cents,
                        "currency": ccy,
                    },
                    "metadata": {
                        "gl_account": accounts::CREW_TIPS_PAYABLE,
                        "line_kind": "crew_tip"
                    }
                }));
                Some(accounts::CREW_TIPS_PAYABLE.to_string())
            } else {
                None
            };

            let mut order_metadata = req.metadata.clone();
            if let Some(ref acct) = tip_account {
                order_metadata.insert("tip_gl_account".to_string(), acct.clone());
            }

            let body = serde_json::json!({
                "idempotency_key": req.idempotency_key,
                "order": {
                    "location_id": self.location_id,
                    "reference_id": req.invoice_id,
                    "line_items": line_items,
                    "metadata": order_metadata,
                },
                "checkout_options": {
                    "redirect_url": req.success_url,
                    "allow_tipping": true,
                }
            });

            let resp = self
                .client
                .post(format!(
                    "{}/v2/online-checkout/payment-links",
                    self.base_url
                ))
                .bearer_auth(&self.access_token)
                .header("Square-Version", "2025-01-23")
                .json(&body)
                .send()
                .await?;

            let parsed: SquarePaymentLinkApiResponse = ensure_success_json("square", resp).await?;
            let url = reject_fake_checkout_url("square", &parsed.payment_link.url)?;
            let status = if parsed.payment_link.order_id.is_some() {
                "active"
            } else {
                "created"
            };

            Ok(PaymentLinkResponse {
                provider: "square".to_string(),
                session_id: parsed.payment_link.id,
                checkout_url: url,
                amount: req.amount,
                tip_amount: tip,
                tip_account,
                currency: ccy,
                status: status.to_string(),
            })
        })
    }
}

/// Computes a Square `x-square-hmacsha256-signature` (`Base64(HMAC-SHA256(key, url || body))`).
pub fn sign_square_webhook(
    signature_key: &str,
    notification_url: &str,
    payload: &[u8],
) -> AdapterResult<String> {
    let mut message = Vec::with_capacity(notification_url.len() + payload.len());
    message.extend_from_slice(notification_url.as_bytes());
    message.extend_from_slice(payload);
    hmac_sha256_base64(signature_key.as_bytes(), &message)
}

/// Verifies Square's `x-square-hmacsha256-signature` header in constant time.
pub fn verify_square_signature(
    signature_key: &str,
    notification_url: &str,
    signature_header: &str,
    payload: &[u8],
) -> AdapterResult<()> {
    let mut message = Vec::with_capacity(notification_url.len() + payload.len());
    message.extend_from_slice(notification_url.as_bytes());
    message.extend_from_slice(payload);
    verify_hmac_sha256_base64(signature_key.as_bytes(), &message, signature_header)
}

// ============================================================================
// Real 94-Character ACH NACHA File Generator (PPD / CCD + ABA Mod-10 Checksum)
// ============================================================================

/// Standard Entry Class (SEC) code for ACH batches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum NachaSecCode {
    /// Prearranged Payment and Deposit (consumer/payroll direct deposit).
    Ppd,
    /// Corporate Credit or Debit (B2B vendor/customer ACH).
    Ccd,
}

impl NachaSecCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ppd => "PPD",
            Self::Ccd => "CCD",
        }
    }
}

/// NACHA Entry Detail transaction code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NachaTransactionCode {
    CheckingCredit,
    CheckingDebit,
    SavingsCredit,
    SavingsDebit,
}

impl NachaTransactionCode {
    pub fn code_str(self) -> &'static str {
        match self {
            Self::CheckingCredit => "22",
            Self::CheckingDebit => "27",
            Self::SavingsCredit => "32",
            Self::SavingsDebit => "37",
        }
    }

    pub fn is_debit(self) -> bool {
        matches!(self, Self::CheckingDebit | Self::SavingsDebit)
    }

    pub fn is_credit(self) -> bool {
        matches!(self, Self::CheckingCredit | Self::SavingsCredit)
    }
}

/// Validates a 9-digit US ABA routing transit number using the official Mod-10 weighted checksum:
/// `3*(d0 + d3 + d6) + 7*(d1 + d4 + d7) + 1*(d2 + d5 + d8) % 10 == 0`.
pub fn validate_aba_routing_number(routing: &str) -> AdapterResult<()> {
    let trimmed = routing.trim();
    if trimmed.len() != 9 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AdapterError::ChecksumValidation(format!(
            "ABA routing number '{trimmed}' must be exactly 9 ASCII digits"
        )));
    }
    if trimmed == "000000000" {
        return Err(AdapterError::ChecksumValidation(
            "ABA routing number must not be all zeros".to_string(),
        ));
    }
    let digits: Vec<u32> = trimmed.bytes().map(|b| u32::from(b - b'0')).collect();
    let checksum = 3 * (digits[0] + digits[3] + digits[6])
        + 7 * (digits[1] + digits[4] + digits[7])
        + (digits[2] + digits[5] + digits[8]);
    if checksum % 10 != 0 {
        return Err(AdapterError::ChecksumValidation(format!(
            "ABA routing number '{trimmed}' failed Mod-10 checksum (weighted sum {checksum})"
        )));
    }
    Ok(())
}

/// Single Entry Detail (`6`) record inside a NACHA batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NachaEntry {
    pub transaction_code: NachaTransactionCode,
    pub receiving_dfi_routing: String,
    pub dfi_account_number: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub individual_id: String,
    pub individual_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discretionary_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_number: Option<String>,
}

/// Single Batch (`5` header + `6` entries + `8` control) inside a NACHA file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NachaBatch {
    pub sec_code: NachaSecCode,
    pub company_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_discretionary_data: Option<String>,
    pub company_id: String,
    pub company_entry_description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_descriptive_date: Option<String>,
    pub effective_entry_date: NaiveDate,
    /// 8-digit ODFI routing prefix or 9-digit validated ABA routing number.
    pub originating_dfi_id: String,
    pub entries: Vec<NachaEntry>,
}

/// Request to generate a complete 94-character ACH NACHA file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NachaFileRequest {
    /// 9-digit ABA routing number of the receiving ACH operator / bank.
    pub immediate_destination: String,
    /// 9-digit ABA routing number or 10-digit company/EIN origin identifier.
    pub immediate_origin: String,
    pub immediate_destination_name: String,
    pub immediate_origin_name: String,
    pub file_creation_datetime: NaiveDateTime,
    #[serde(default = "default_file_id_modifier")]
    pub file_id_modifier: char,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_code: Option<String>,
    pub batches: Vec<NachaBatch>,
}

fn default_file_id_modifier() -> char {
    'A'
}

/// Rendered 94-character NACHA file output plus control totals and SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NachaFileOutput {
    pub content: String,
    pub line_count: usize,
    pub block_count: usize,
    pub batch_count: usize,
    pub entry_count: usize,
    pub entry_hash: u64,
    pub total_debit_cents: u64,
    pub total_credit_cents: u64,
    pub sha256_hex: String,
}

fn nacha_alpha(raw: &str, width: usize) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() {
                c.to_ascii_uppercase()
            } else {
                ' '
            }
        })
        .take(width)
        .collect();
    while cleaned.len() < width {
        cleaned.push(' ');
    }
    cleaned
}

fn nacha_numeric(value: u128, width: usize, field: &str) -> AdapterResult<String> {
    let s = format!("{value:0>width$}");
    if s.len() > width {
        return Err(AdapterError::InvalidInput(format!(
            "NACHA numeric field '{field}' value {value} exceeds {width} digits"
        )));
    }
    Ok(s)
}

fn format_immediate_field(raw: &str, validate_aba_always: bool, field: &str) -> AdapterResult<String> {
    let trimmed = raw.trim();
    if validate_aba_always {
        validate_aba_routing_number(trimmed)?;
        return Ok(format!(" {trimmed}"));
    }
    if trimmed.len() == 9 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        validate_aba_routing_number(trimmed)?;
        return Ok(format!(" {trimmed}"));
    }
    if trimmed.len() == 10 && trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Ok(trimmed.to_ascii_uppercase());
    }
    Err(AdapterError::InvalidInput(format!(
        "NACHA {field} '{trimmed}' must be a valid 9-digit ABA routing number or 10-character origin ID"
    )))
}

fn extract_odfi_8(raw: &str) -> AdapterResult<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 9 {
        validate_aba_routing_number(trimmed)?;
        return Ok(trimmed[..8].to_string());
    }
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(trimmed.to_string());
    }
    Err(AdapterError::InvalidInput(format!(
        "NACHA originating_dfi_id '{trimmed}' must be 8 digits or a valid 9-digit ABA routing number"
    )))
}

/// Generates a specification-compliant 94-character fixed-width ACH NACHA file (`1`, `5`, `6`, `8`, `9`)
/// with ABA Mod-10 routing validation, entry hash & control totals, and `9999...` 10-line block padding.
pub fn generate_nacha_file(req: &NachaFileRequest) -> AdapterResult<NachaFileOutput> {
    if req.batches.is_empty() {
        return Err(AdapterError::InvalidInput(
            "NACHA file requires at least one batch".to_string(),
        ));
    }
    if !req.file_id_modifier.is_ascii_uppercase() && !req.file_id_modifier.is_ascii_digit() {
        return Err(AdapterError::InvalidInput(
            "NACHA file_id_modifier must be ASCII A-Z or 0-9".to_string(),
        ));
    }

    let imm_dest = format_immediate_field(&req.immediate_destination, true, "immediate_destination")?;
    let imm_orig = format_immediate_field(&req.immediate_origin, false, "immediate_origin")?;
    let file_date = req.file_creation_datetime.format("%y%m%d").to_string();
    let file_time = req.file_creation_datetime.format("%H%M").to_string();

    let mut lines: Vec<String> = Vec::new();

    // Record 1: File Header (94 chars)
    let file_header = format!(
        "101{imm_dest}{imm_orig}{file_date}{file_time}{}094101{}{}{}",
        req.file_id_modifier,
        nacha_alpha(&req.immediate_destination_name, 23),
        nacha_alpha(&req.immediate_origin_name, 23),
        nacha_alpha(req.reference_code.as_deref().unwrap_or(""), 8),
    );
    debug_assert_eq!(file_header.len(), NACHA_RECORD_LEN);
    lines.push(file_header);

    let mut file_entry_count: usize = 0;
    let mut file_entry_hash: u128 = 0;
    let mut file_debit_cents: u128 = 0;
    let mut file_credit_cents: u128 = 0;

    for (batch_idx, batch) in req.batches.iter().enumerate() {
        if batch.entries.is_empty() {
            return Err(AdapterError::InvalidInput(format!(
                "NACHA batch {} must contain at least one entry",
                batch_idx + 1
            )));
        }
        let batch_num = (batch_idx + 1) as u128;
        let odfi8 = extract_odfi_8(&batch.originating_dfi_id)?;
        let company_id = nacha_alpha(&batch.company_id, 10);

        let has_debits = batch.entries.iter().any(|e| e.transaction_code.is_debit());
        let has_credits = batch.entries.iter().any(|e| e.transaction_code.is_credit());
        let service_class = match (has_credits, has_debits) {
            (true, false) => "220",
            (false, true) => "225",
            _ => "200",
        };

        // Record 5: Batch Header (94 chars)
        let desc_date = batch
            .company_descriptive_date
            .as_deref()
            .unwrap_or("")
            .trim();
        let eff_date = batch.effective_entry_date.format("%y%m%d").to_string();
        let batch_header = format!(
            "5{service_class}{}{}{company_id}{}{}{}{eff_date}   1{odfi8}{}",
            nacha_alpha(&batch.company_name, 16),
            nacha_alpha(batch.company_discretionary_data.as_deref().unwrap_or(""), 20),
            batch.sec_code.as_str(),
            nacha_alpha(&batch.company_entry_description, 10),
            nacha_alpha(desc_date, 6),
            nacha_numeric(batch_num, 7, "batch_number")?,
        );
        debug_assert_eq!(batch_header.len(), NACHA_RECORD_LEN);
        lines.push(batch_header);

        let mut batch_hash: u128 = 0;
        let mut batch_debit_cents: u128 = 0;
        let mut batch_credit_cents: u128 = 0;

        for (entry_idx, entry) in batch.entries.iter().enumerate() {
            validate_aba_routing_number(&entry.receiving_dfi_routing)?;
            if entry.amount <= Decimal::ZERO {
                return Err(AdapterError::InvalidInput(format!(
                    "NACHA entry {} amount must be strictly positive",
                    entry_idx + 1
                )));
            }
            if entry.dfi_account_number.trim().is_empty() {
                return Err(AdapterError::InvalidInput(format!(
                    "NACHA entry {} dfi_account_number must not be empty",
                    entry_idx + 1
                )));
            }

            let routing = entry.receiving_dfi_routing.trim();
            let rdfi8 = &routing[..8];
            let check_digit = &routing[8..9];
            let rdfi8_num: u128 = rdfi8.parse().map_err(|e| {
                AdapterError::ChecksumValidation(format!("invalid receiving DFI prefix: {e}"))
            })?;
            batch_hash = (batch_hash + rdfi8_num) % 10_000_000_000u128;

            let amt_cents_i64 = decimal_to_cents(entry.amount)?;
            if amt_cents_i64 <= 0 {
                return Err(AdapterError::InvalidInput(
                    "NACHA entry amount must be at least $0.01".to_string(),
                ));
            }
            let amt_cents = amt_cents_i64 as u128;
            if entry.transaction_code.is_debit() {
                batch_debit_cents += amt_cents;
            } else {
                batch_credit_cents += amt_cents;
            }

            let trace = match entry.trace_number.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(explicit) if explicit.len() == 15 && explicit.bytes().all(|b| b.is_ascii_digit()) => {
                    explicit.to_string()
                }
                Some(explicit) => {
                    return Err(AdapterError::InvalidInput(format!(
                        "NACHA trace_number '{explicit}' must be exactly 15 ASCII digits"
                    )));
                }
                None => format!(
                    "{odfi8}{}",
                    nacha_numeric((file_entry_count + 1) as u128, 7, "trace_sequence")?
                ),
            };

            // Record 6: Entry Detail (94 chars)
            let detail = format!(
                "6{}{rdfi8}{check_digit}{}{}{}{}{}0{trace}",
                entry.transaction_code.code_str(),
                nacha_alpha(&entry.dfi_account_number, 17),
                nacha_numeric(amt_cents, 10, "entry_amount_cents")?,
                nacha_alpha(&entry.individual_id, 15),
                nacha_alpha(&entry.individual_name, 22),
                nacha_alpha(entry.discretionary_data.as_deref().unwrap_or(""), 2),
            );
            debug_assert_eq!(detail.len(), NACHA_RECORD_LEN);
            lines.push(detail);
            file_entry_count += 1;
        }

        // Record 8: Batch Control (94 chars)
        let batch_control = format!(
            "8{service_class}{}{}{}{}{company_id}{}{}{odfi8}{}",
            nacha_numeric(batch.entries.len() as u128, 6, "batch_entry_count")?,
            nacha_numeric(batch_hash, 10, "batch_entry_hash")?,
            nacha_numeric(batch_debit_cents, 12, "batch_debit_cents")?,
            nacha_numeric(batch_credit_cents, 12, "batch_credit_cents")?,
            " ".repeat(19),
            " ".repeat(6),
            nacha_numeric(batch_num, 7, "batch_number")?,
        );
        debug_assert_eq!(batch_control.len(), NACHA_RECORD_LEN);
        lines.push(batch_control);

        file_entry_hash = (file_entry_hash + batch_hash) % 10_000_000_000u128;
        file_debit_cents += batch_debit_cents;
        file_credit_cents += batch_credit_cents;
    }

    // Record 9: File Control (94 chars). Non-padding line count includes Record 9 itself.
    let non_padding_lines = lines.len() + 1;
    let block_count = non_padding_lines.div_ceil(NACHA_BLOCKING_FACTOR);

    let file_control = format!(
        "9{}{}{}{}{}{}{}",
        nacha_numeric(req.batches.len() as u128, 6, "file_batch_count")?,
        nacha_numeric(block_count as u128, 6, "file_block_count")?,
        nacha_numeric(file_entry_count as u128, 8, "file_entry_count")?,
        nacha_numeric(file_entry_hash, 10, "file_entry_hash")?,
        nacha_numeric(file_debit_cents, 12, "file_debit_cents")?,
        nacha_numeric(file_credit_cents, 12, "file_credit_cents")?,
        " ".repeat(39),
    );
    debug_assert_eq!(file_control.len(), NACHA_RECORD_LEN);
    lines.push(file_control);

    // 10-line block padding with 94 '9's
    let pad_line = "9".repeat(NACHA_RECORD_LEN);
    while lines.len() % NACHA_BLOCKING_FACTOR != 0 {
        lines.push(pad_line.clone());
    }

    for (idx, line) in lines.iter().enumerate() {
        if line.len() != NACHA_RECORD_LEN || !line.is_ascii() {
            return Err(AdapterError::InvalidInput(format!(
                "internal NACHA width invariant violated on line {} (len {})",
                idx + 1,
                line.len()
            )));
        }
    }

    let line_count = lines.len();
    let content = format!("{}\n", lines.join("\n"));
    let digest = sha256_hex(content.as_bytes());

    Ok(NachaFileOutput {
        content,
        line_count,
        block_count,
        batch_count: req.batches.len(),
        entry_count: file_entry_count,
        entry_hash: file_entry_hash as u64,
        total_debit_cents: file_debit_cents as u64,
        total_credit_cents: file_credit_cents as u64,
        sha256_hex: digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn dec(s: &str) -> Decimal {
        s.parse().expect("valid decimal")
    }

    #[tokio::test]
    async fn stripe_checkout_autopay_and_negative_net_payouts_work_end_to_end() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/v1/checkout/sessions"))
            .and(header("authorization", "Bearer sk_live_test_123"))
            .and(header("idempotency-key", "idem-inv-1001"))
            .and(header("stripe-account", "acct_1ConnectShop"))
            .and(body_string_contains("mode=payment"))
            .and(body_string_contains("unit_amount%5D=25000"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "cs_live_a1b2c3",
                "url": "https://checkout.stripe.com/c/pay/cs_live_a1b2c3",
                "status": "open"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v1/setup_intents"))
            .and(header("idempotency-key", "idem-si-1"))
            .and(body_string_contains("usage=off_session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "seti_1AutoPay",
                "client_secret": "seti_1AutoPay_secret_xyz",
                "status": "requires_payment_method",
                "customer": "cus_devon_01"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v1/payment_intents"))
            .and(header("idempotency-key", "idem-pi-1"))
            .and(body_string_contains("off_session=true"))
            .and(body_string_contains("confirm=true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "pi_1AutoPayCharge",
                "status": "succeeded",
                "amount": 18500,
                "currency": "usd"
            })))
            .mount(&server)
            .await;

        // Negative net balance transaction (refund + fee clawback) & negative net payout!
        Mock::given(method("GET"))
            .and(path("/v1/balance_transactions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {
                        "id": "txn_refund_01",
                        "type": "refund",
                        "amount": -15000,
                        "fee": 0,
                        "net": -15000,
                        "currency": "usd",
                        "available_on": 1750000000,
                        "description": "Invoice refund"
                    }
                ]
            })))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/v1/payouts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {
                        "id": "po_neg_01",
                        "amount": -4250,
                        "currency": "usd",
                        "arrival_date": 1750000000,
                        "status": "paid",
                        "method": "standard"
                    }
                ]
            })))
            .mount(&server)
            .await;

        let stripe = StripeAdapter::new(StripeConfig::new(server.uri(), "sk_live_test_123"))
            .expect("valid stripe");

        let link = stripe
            .create_payment_link(&PaymentLinkRequest {
                invoice_id: "INV-1001".to_string(),
                description: "CNC Bracket Batch #12".to_string(),
                amount: dec("250.00"),
                currency: "USD".to_string(),
                customer_email: Some("buyer@acme.example".to_string()),
                success_url: "https://erp.acme.example/paid".to_string(),
                cancel_url: "https://erp.acme.example/cancel".to_string(),
                tip_amount: None,
                connected_account_id: Some("acct_1ConnectShop".to_string()),
                application_fee_amount: Some(dec("5.00")),
                idempotency_key: "idem-inv-1001".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("stripe checkout link");
        assert_eq!(link.session_id, "cs_live_a1b2c3");
        assert!(!link.checkout_url.contains("checkout.sandbox.local"));

        let si = stripe
            .create_autopay_setup_intent(&AutoPaySetupRequest {
                customer_id: "cus_devon_01".to_string(),
                payment_method_types: vec!["card".to_string()],
                usage: "off_session".to_string(),
                idempotency_key: "idem-si-1".to_string(),
                connected_account_id: None,
            })
            .await
            .expect("setup intent");
        assert_eq!(si.setup_intent_id, "seti_1AutoPay");

        let pi = stripe
            .charge_off_session(&OffSessionChargeRequest {
                customer_id: "cus_devon_01".to_string(),
                payment_method_id: "pm_card_visa".to_string(),
                invoice_id: "INV-1002".to_string(),
                amount: dec("185.00"),
                currency: "USD".to_string(),
                idempotency_key: "idem-pi-1".to_string(),
                connected_account_id: None,
                application_fee_amount: None,
            })
            .await
            .expect("off-session charge");
        assert_eq!(pi.status, "succeeded");
        assert_eq!(pi.amount, dec("185.00"));

        let btx = stripe
            .list_balance_transactions(None, Some(10), None)
            .await
            .expect("balance txns");
        assert_eq!(btx[0].net, dec("-150.00"));

        let payouts = stripe.list_payouts(Some(10), None).await.expect("payouts");
        assert_eq!(payouts[0].payout_id, "po_neg_01");
        assert_eq!(payouts[0].amount, dec("-42.50"));
    }

    #[tokio::test]
    async fn stripe_rejects_fake_checkout_sandbox_local_url_from_upstream() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/checkout/sessions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "cs_fake",
                "url": "https://checkout.sandbox.local/bomcad/pay/INV-1",
                "status": "open"
            })))
            .mount(&server)
            .await;

        let stripe = StripeAdapter::new(StripeConfig::new(server.uri(), "sk_live_test"))
            .expect("valid stripe");
        let err = stripe
            .create_payment_link(&PaymentLinkRequest {
                invoice_id: "INV-1".to_string(),
                description: "Item".to_string(),
                amount: dec("50.00"),
                currency: "USD".to_string(),
                customer_email: None,
                success_url: "https://shop.example/ok".to_string(),
                cancel_url: "https://shop.example/no".to_string(),
                tip_amount: None,
                connected_account_id: None,
                application_fee_amount: None,
                idempotency_key: "idem-reject-fake".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect_err("must reject checkout.sandbox.local");
        assert!(matches!(err, AdapterError::InvalidResponse { .. }));
    }

    #[test]
    fn stripe_hmac_signature_verifies_valid_and_rejects_invalid_or_replayed() {
        let secret = "whsec_test_stripe_signing_key";
        let payload = br#"{"id":"evt_123","type":"checkout.session.completed"}"#;
        let now = 1_750_000_000i64;

        let hdr = sign_stripe_webhook(secret, now - 15, payload).expect("sign stripe");
        let ok = verify_stripe_signature(secret, &hdr, payload, now, 300).expect("valid sig");
        assert_eq!(ok.timestamp, now - 15);
        assert_eq!(ok.matched_signatures, 1);

        // Wrong payload
        assert!(verify_stripe_signature(secret, &hdr, b"{}", now, 300).is_err());
        // Wrong secret
        assert!(verify_stripe_signature("whsec_wrong", &hdr, payload, now, 300).is_err());
        // Outside replay window (> 300s old)
        assert!(verify_stripe_signature(secret, &hdr, payload, now + 600, 300).is_err());
        // Missing v1
        assert!(verify_stripe_signature(secret, "t=1750000000", payload, now, 300).is_err());
    }

    #[tokio::test]
    async fn square_payment_link_routes_tips_to_2250_and_verifies_webhook_hmac() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/v2/online-checkout/payment-links"))
            .and(header("authorization", "Bearer sq_live_token"))
            .and(body_partial_json(json!({
                "order": {
                    "location_id": "LOC_LAWN_01",
                    "metadata": { "tip_gl_account": "2250" }
                }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "payment_link": {
                    "id": "SQPL_991",
                    "url": "https://square.link/u/live991",
                    "order_id": "SQORD_991"
                }
            })))
            .mount(&server)
            .await;

        let square = SquareAdapter::new(SquareConfig::new(
            server.uri(),
            "sq_live_token",
            "LOC_LAWN_01",
        ))
        .expect("valid square");

        let link = square
            .create_payment_link(&PaymentLinkRequest {
                invoice_id: "INV-LAWN-44".to_string(),
                description: "Spring Mulch & Turf Service".to_string(),
                amount: dec("150.00"),
                currency: "USD".to_string(),
                customer_email: None,
                success_url: "https://devonlawn.example/thanks".to_string(),
                cancel_url: "https://devonlawn.example/cancel".to_string(),
                tip_amount: Some(dec("25.00")),
                connected_account_id: None,
                application_fee_amount: None,
                idempotency_key: "sq-idem-44".to_string(),
                metadata: BTreeMap::new(),
            })
            .await
            .expect("square link");

        assert_eq!(link.checkout_url, "https://square.link/u/live991");
        assert_eq!(link.tip_amount, dec("25.00"));
        assert_eq!(link.tip_account.as_deref(), Some("2250"));

        let notif_url = "https://erp.devonlawn.example/api/v2/webhooks/square";
        let body = br#"{"type":"payment.updated","data":{"id":"pay_1"}}"#;
        let sig = sign_square_webhook("sq_wh_key", notif_url, body).expect("sign sq");
        verify_square_signature("sq_wh_key", notif_url, &sig, body).expect("valid sq sig");
        assert!(verify_square_signature("sq_wh_key", notif_url, "bad==", body).is_err());
    }

    #[test]
    fn nacha_generator_emits_valid_94_char_records_checks_aba_checksum_and_pads_10_line_blocks() {
        // Valid ABA Mod-10 routing numbers: 021000021 (Chase), 121000358 (BofA)
        validate_aba_routing_number("021000021").expect("valid Chase ABA");
        validate_aba_routing_number("121000358").expect("valid BofA ABA");
        assert!(validate_aba_routing_number("021000022").is_err());
        assert!(validate_aba_routing_number("000000000").is_err());
        assert!(validate_aba_routing_number("12345").is_err());

        let creation = NaiveDate::from_ymd_opt(2026, 6, 25)
            .unwrap()
            .and_hms_opt(14, 30, 0)
            .unwrap();

        let req = NachaFileRequest {
            immediate_destination: "021000021".to_string(),
            immediate_origin: "1234567890".to_string(),
            immediate_destination_name: "JPMORGAN CHASE".to_string(),
            immediate_origin_name: "VOSS FARMS LLC".to_string(),
            file_creation_datetime: creation,
            file_id_modifier: 'A',
            reference_code: Some("PR0625".to_string()),
            batches: vec![NachaBatch {
                sec_code: NachaSecCode::Ppd,
                company_name: "VOSS FARMS LLC".to_string(),
                company_discretionary_data: Some("BIWEEKLY".to_string()),
                company_id: "1471234567".to_string(),
                company_entry_description: "PAYROLL".to_string(),
                company_descriptive_date: Some("260625".to_string()),
                effective_entry_date: NaiveDate::from_ymd_opt(2026, 6, 26).unwrap(),
                originating_dfi_id: "021000021".to_string(),
                entries: vec![
                    NachaEntry {
                        transaction_code: NachaTransactionCode::CheckingCredit,
                        receiving_dfi_routing: "121000358".to_string(),
                        dfi_account_number: "9988776655".to_string(),
                        amount: dec("1425.50"),
                        individual_id: "EMP-001".to_string(),
                        individual_name: "JANE OPERATOR".to_string(),
                        discretionary_data: None,
                        trace_number: None,
                    },
                    NachaEntry {
                        transaction_code: NachaTransactionCode::CheckingDebit,
                        receiving_dfi_routing: "021000021".to_string(),
                        dfi_account_number: "1122334455".to_string(),
                        amount: dec("1425.50"),
                        individual_id: "OFFSET-01".to_string(),
                        individual_name: "VOSS OPERATING".to_string(),
                        discretionary_data: None,
                        trace_number: None,
                    },
                ],
            }],
        };

        let out = generate_nacha_file(&req).expect("valid NACHA");
        let lines: Vec<&str> = out.content.lines().collect();
        assert_eq!(lines.len(), 10, "6 non-pad lines must pad to 10-line block");
        assert_eq!(out.block_count, 1);
        assert_eq!(out.entry_count, 2);
        assert_eq!(out.total_debit_cents, 142_550);
        assert_eq!(out.total_credit_cents, 142_550);
        assert_eq!(out.entry_hash, 12_100_035 + 2_100_002);

        for (i, line) in lines.iter().enumerate() {
            assert_eq!(
                line.len(),
                94,
                "line {} must be exactly 94 chars, got {}",
                i + 1,
                line.len()
            );
        }
        assert!(lines[0].starts_with("101 02100002112345678902606251430A094101"));
        assert!(lines[1].starts_with("5200VOSS FARMS LLC"));
        assert_eq!(&lines[1][50..53], "PPD");
        assert!(lines[2].starts_with("622121000358"));
        assert!(lines[3].starts_with("627021000021"));
        assert!(lines[4].starts_with("8200000002"));
        assert!(lines[5].starts_with("900000100000100000002"));
        for pad in &lines[6..10] {
            assert_eq!(*pad, "9".repeat(94));
        }

        // Reject invalid ABA checksum inside entry
        let mut bad_req = req;
        bad_req.batches[0].entries[0].receiving_dfi_routing = "121000359".to_string();
        assert!(matches!(
            generate_nacha_file(&bad_req),
            Err(AdapterError::ChecksumValidation(_))
        ));
    }
}
