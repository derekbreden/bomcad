//! Live async HTTP adapters for **Commerce** (Shopify, WooCommerce), **Shipping** (EasyPost,
//! ShipStation), and **White-Label Communications** (Resend email, Twilio SMS).

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::{
    AdapterError, AdapterResult, BoxFuture, DEFAULT_HTTP_TIMEOUT_SECS, build_http_client,
    ensure_success_json, form_urlencode, hmac_sha256_base64, normalize_base_url,
    parse_json_decimal, require_secret, verify_hmac_sha256_base64,
};

/// Default Shopify Admin REST API version.
pub const SHOPIFY_API_VERSION: &str = "2025-01";
/// Official EasyPost production base URL.
pub const EASYPOST_PRODUCTION_BASE_URL: &str = "https://api.easypost.com";
/// Official ShipStation production base URL.
pub const SHIPSTATION_PRODUCTION_BASE_URL: &str = "https://ssapi.shipstation.com";
/// Official Resend production base URL.
pub const RESEND_PRODUCTION_BASE_URL: &str = "https://api.resend.com";
/// Official Twilio production base URL.
pub const TWILIO_PRODUCTION_BASE_URL: &str = "https://api.twilio.com";

// ============================================================================
// 1. Commerce Adapters (Shopify & WooCommerce)
// ============================================================================

/// Query parameters for fetching e-commerce orders.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommerceOrdersQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Normalized e-commerce order line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommerceOrderLine {
    pub sku: String,
    pub title: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
}

/// Normalized e-commerce order synced from Shopify or WooCommerce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommerceOrder {
    pub provider: String,
    pub order_id: String,
    pub order_number: String,
    pub created_at: String,
    pub currency: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub shipping_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_price: Decimal,
    pub financial_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_email: Option<String>,
    pub lines: Vec<CommerceOrderLine>,
}

/// Async trait implemented by e-commerce channel adapters.
pub trait CommerceAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn fetch_orders<'a>(
        &'a self,
        query: &'a CommerceOrdersQuery,
    ) -> BoxFuture<'a, AdapterResult<Vec<CommerceOrder>>>;
}

/// Configuration for [`ShopifyAdapter`].
#[derive(Debug, Clone)]
pub struct ShopifyConfig {
    pub base_url: String,
    pub access_token: String,
    pub api_version: String,
    pub webhook_secret: Option<String>,
    pub timeout_secs: u64,
}

impl ShopifyConfig {
    pub fn new(base_url: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            access_token: access_token.into(),
            api_version: SHOPIFY_API_VERSION.to_string(),
            webhook_secret: None,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Shopify Admin API (`GET /admin/api/2025-01/orders.json`).
#[derive(Debug, Clone)]
pub struct ShopifyAdapter {
    client: reqwest::Client,
    base_url: String,
    access_token: String,
    api_version: String,
}

impl ShopifyAdapter {
    pub fn new(config: ShopifyConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "shopify")?;
        let access_token =
            require_secret(&config.access_token, "shopify", "access_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            access_token,
            api_version: config.api_version,
        })
    }
}

/// Signs a payload using Shopify's `X-Shopify-Hmac-Sha256` format (`Base64(HMAC-SHA256(secret, body))`).
pub fn sign_shopify_webhook(webhook_secret: &str, body: &[u8]) -> AdapterResult<String> {
    hmac_sha256_base64(webhook_secret.as_bytes(), body)
}

/// Constant-time verification of Shopify's `X-Shopify-Hmac-Sha256` webhook header.
pub fn verify_shopify_webhook(
    webhook_secret: &str,
    hmac_header: &str,
    body: &[u8],
) -> AdapterResult<()> {
    verify_hmac_sha256_base64(webhook_secret.as_bytes(), body, hmac_header)
}

#[derive(Debug, Deserialize)]
struct ShopifyOrdersEnvelopeRaw {
    orders: Vec<ShopifyOrderRaw>,
}

#[derive(Debug, Deserialize)]
struct ShopifyOrderRaw {
    id: Value,
    #[serde(default)]
    name: Option<String>,
    created_at: String,
    #[serde(default)]
    currency: Option<String>,
    subtotal_price: Value,
    total_tax: Value,
    total_price: Value,
    #[serde(default)]
    financial_status: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    total_shipping_price_set: Option<ShopifyMoneySetRaw>,
    #[serde(default)]
    line_items: Vec<ShopifyLineItemRaw>,
}

#[derive(Debug, Deserialize)]
struct ShopifyMoneySetRaw {
    shop_money: ShopifyMoneyRaw,
}

#[derive(Debug, Deserialize)]
struct ShopifyMoneyRaw {
    amount: Value,
}

#[derive(Debug, Deserialize)]
struct ShopifyLineItemRaw {
    #[serde(default)]
    sku: Option<String>,
    title: String,
    quantity: Value,
    price: Value,
    #[serde(default)]
    tax_lines: Vec<ShopifyTaxLineRaw>,
}

#[derive(Debug, Deserialize)]
struct ShopifyTaxLineRaw {
    price: Value,
}

impl CommerceAdapter for ShopifyAdapter {
    fn provider_name(&self) -> &'static str {
        "shopify"
    }

    fn fetch_orders<'a>(
        &'a self,
        query: &'a CommerceOrdersQuery,
    ) -> BoxFuture<'a, AdapterResult<Vec<CommerceOrder>>> {
        Box::pin(async move {
            let mut url = format!(
                "{}/admin/api/{}/orders.json",
                self.base_url, self.api_version
            );
            let mut qs = Vec::new();
            if let Some(ref st) = query.status {
                qs.push(format!("status={st}"));
            }
            if let Some(ref since) = query.since {
                qs.push(format!("created_at_min={since}"));
            }
            if let Some(limit) = query.limit {
                qs.push(format!("limit={limit}"));
            }
            if !qs.is_empty() {
                url.push('?');
                url.push_str(&qs.join("&"));
            }

            let resp = self
                .client
                .get(url)
                .header("X-Shopify-Access-Token", &self.access_token)
                .send()
                .await?;
            let parsed: ShopifyOrdersEnvelopeRaw = ensure_success_json("shopify", resp).await?;

            let mut out = Vec::with_capacity(parsed.orders.len());
            for o in parsed.orders {
                let order_id = match &o.id {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let shipping_total = o
                    .total_shipping_price_set
                    .as_ref()
                    .map(|s| parse_json_decimal(&s.shop_money.amount, "shipping"))
                    .transpose()?
                    .unwrap_or(Decimal::ZERO);

                let mut lines = Vec::with_capacity(o.line_items.len());
                for li in o.line_items {
                    let mut tax_sum = Decimal::ZERO;
                    for tl in &li.tax_lines {
                        tax_sum += parse_json_decimal(&tl.price, "tax_line.price")?;
                    }
                    lines.push(CommerceOrderLine {
                        sku: li.sku.unwrap_or_default(),
                        title: li.title,
                        quantity: parse_json_decimal(&li.quantity, "line_item.quantity")?,
                        unit_price: parse_json_decimal(&li.price, "line_item.price")?,
                        tax_amount: tax_sum,
                    });
                }

                out.push(CommerceOrder {
                    provider: "shopify".to_string(),
                    order_number: o.name.unwrap_or_else(|| order_id.clone()),
                    order_id,
                    created_at: o.created_at,
                    currency: o
                        .currency
                        .unwrap_or_else(|| "USD".to_string())
                        .to_ascii_uppercase(),
                    subtotal: parse_json_decimal(&o.subtotal_price, "subtotal_price")?,
                    total_tax: parse_json_decimal(&o.total_tax, "total_tax")?,
                    shipping_total,
                    total_price: parse_json_decimal(&o.total_price, "total_price")?,
                    financial_status: o.financial_status.unwrap_or_else(|| "paid".to_string()),
                    customer_email: o.email,
                    lines,
                });
            }
            Ok(out)
        })
    }
}

/// Configuration for [`WooCommerceAdapter`].
#[derive(Debug, Clone)]
pub struct WooCommerceConfig {
    pub base_url: String,
    pub consumer_key: String,
    pub consumer_secret: String,
    pub webhook_secret: Option<String>,
    pub timeout_secs: u64,
}

impl WooCommerceConfig {
    pub fn new(
        base_url: impl Into<String>,
        consumer_key: impl Into<String>,
        consumer_secret: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            consumer_key: consumer_key.into(),
            consumer_secret: consumer_secret.into(),
            webhook_secret: None,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for WooCommerce (`GET /wp-json/wc/v3/orders`).
#[derive(Debug, Clone)]
pub struct WooCommerceAdapter {
    client: reqwest::Client,
    base_url: String,
    consumer_key: String,
    consumer_secret: String,
}

impl WooCommerceAdapter {
    pub fn new(config: WooCommerceConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "woocommerce")?;
        let consumer_key =
            require_secret(&config.consumer_key, "woocommerce", "consumer_key")?.to_string();
        let consumer_secret =
            require_secret(&config.consumer_secret, "woocommerce", "consumer_secret")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            consumer_key,
            consumer_secret,
        })
    }
}

/// Verifies WooCommerce's `X-WC-Webhook-Signature` (`Base64(HMAC-SHA256(secret, body))`).
pub fn verify_woocommerce_webhook(
    webhook_secret: &str,
    signature_header: &str,
    body: &[u8],
) -> AdapterResult<()> {
    verify_hmac_sha256_base64(webhook_secret.as_bytes(), body, signature_header)
}

#[derive(Debug, Deserialize)]
struct WooOrderRaw {
    id: Value,
    #[serde(default)]
    number: Option<String>,
    date_created_gmt: String,
    currency: String,
    total: Value,
    total_tax: Value,
    #[serde(default)]
    shipping_total: Option<Value>,
    status: String,
    #[serde(default)]
    billing: Option<WooBillingRaw>,
    #[serde(default)]
    line_items: Vec<WooLineItemRaw>,
}

#[derive(Debug, Deserialize)]
struct WooBillingRaw {
    #[serde(default)]
    email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WooLineItemRaw {
    #[serde(default)]
    sku: Option<String>,
    name: String,
    quantity: Value,
    price: Value,
    #[serde(default)]
    total_tax: Option<Value>,
}

impl CommerceAdapter for WooCommerceAdapter {
    fn provider_name(&self) -> &'static str {
        "woocommerce"
    }

    fn fetch_orders<'a>(
        &'a self,
        query: &'a CommerceOrdersQuery,
    ) -> BoxFuture<'a, AdapterResult<Vec<CommerceOrder>>> {
        Box::pin(async move {
            let mut url = format!("{}/wp-json/wc/v3/orders", self.base_url);
            let mut qs = Vec::new();
            if let Some(ref st) = query.status {
                qs.push(format!("status={st}"));
            }
            if let Some(ref since) = query.since {
                qs.push(format!("after={since}"));
            }
            if let Some(limit) = query.limit {
                qs.push(format!("per_page={limit}"));
            }
            if !qs.is_empty() {
                url.push('?');
                url.push_str(&qs.join("&"));
            }

            let resp = self
                .client
                .get(url)
                .basic_auth(&self.consumer_key, Some(&self.consumer_secret))
                .send()
                .await?;
            let raw_orders: Vec<WooOrderRaw> = ensure_success_json("woocommerce", resp).await?;

            let mut out = Vec::with_capacity(raw_orders.len());
            for o in raw_orders {
                let order_id = match &o.id {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let total_price = parse_json_decimal(&o.total, "total")?;
                let total_tax = parse_json_decimal(&o.total_tax, "total_tax")?;
                let shipping_total = o
                    .shipping_total
                    .as_ref()
                    .map(|v| parse_json_decimal(v, "shipping_total"))
                    .transpose()?
                    .unwrap_or(Decimal::ZERO);
                let subtotal = total_price - total_tax - shipping_total;

                let mut lines = Vec::with_capacity(o.line_items.len());
                for li in o.line_items {
                    let tax_amount = li
                        .total_tax
                        .as_ref()
                        .map(|v| parse_json_decimal(v, "line_item.total_tax"))
                        .transpose()?
                        .unwrap_or(Decimal::ZERO);
                    lines.push(CommerceOrderLine {
                        sku: li.sku.unwrap_or_default(),
                        title: li.name,
                        quantity: parse_json_decimal(&li.quantity, "line_item.quantity")?,
                        unit_price: parse_json_decimal(&li.price, "line_item.price")?,
                        tax_amount,
                    });
                }

                out.push(CommerceOrder {
                    provider: "woocommerce".to_string(),
                    order_number: o.number.unwrap_or_else(|| order_id.clone()),
                    order_id,
                    created_at: o.date_created_gmt,
                    currency: o.currency.to_ascii_uppercase(),
                    subtotal,
                    total_tax,
                    shipping_total,
                    total_price,
                    financial_status: o.status,
                    customer_email: o.billing.and_then(|b| b.email),
                    lines,
                });
            }
            Ok(out)
        })
    }
}

// ============================================================================
// 2. Shipping Adapters (EasyPost & ShipStation)
// ============================================================================

/// Postal address for shipment origin or destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingAddress {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    pub street1: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street2: Option<String>,
    pub city: String,
    pub state: String,
    pub zip: String,
    #[serde(default = "default_us")]
    pub country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
}

fn default_us() -> String {
    "US".to_string()
}

/// Physical parcel dimensions (inches) and weight (ounces).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParcelSpec {
    #[serde(with = "rust_decimal::serde::str")]
    pub length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub width_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub height_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_oz: Decimal,
}

/// Request to quote carrier shipping rates and prepare a shipment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShipmentRequest {
    pub from: ShippingAddress,
    pub to: ShippingAddress,
    pub parcel: ParcelSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// Quoted carrier service rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingRate {
    pub rate_id: String,
    pub carrier: String,
    pub service: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_days: Option<u32>,
}

/// Shipment creation result containing available carrier rates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentQuote {
    pub provider: String,
    pub shipment_id: String,
    pub rates: Vec<ShippingRate>,
}

/// Purchased shipping label artifact and carrier tracking code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasedLabel {
    pub provider: String,
    pub shipment_id: String,
    pub tracking_code: String,
    pub carrier: String,
    pub service: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub currency: String,
    pub label_url: String,
    pub label_format: String,
}

/// Async trait implemented by parcel/freight shipping adapters.
pub trait ShippingAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn create_shipment_and_rates<'a>(
        &'a self,
        req: &'a ShipmentRequest,
    ) -> BoxFuture<'a, AdapterResult<ShipmentQuote>>;

    fn buy_label<'a>(
        &'a self,
        shipment_id: &'a str,
        rate_id: &'a str,
        idempotency_key: Option<&'a str>,
    ) -> BoxFuture<'a, AdapterResult<PurchasedLabel>>;
}

/// Configuration for [`EasyPostAdapter`].
#[derive(Debug, Clone)]
pub struct EasyPostConfig {
    pub base_url: String,
    pub api_key: String,
    pub timeout_secs: u64,
}

impl EasyPostConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for EasyPost (`POST /v2/shipments` & `POST /v2/shipments/{id}/buy`).
#[derive(Debug, Clone)]
pub struct EasyPostAdapter {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl EasyPostAdapter {
    pub fn new(config: EasyPostConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "easypost")?;
        let api_key = require_secret(&config.api_key, "easypost", "api_key")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_key,
        })
    }
}

#[derive(Debug, Deserialize)]
struct EasyPostShipmentRaw {
    id: String,
    #[serde(default)]
    rates: Vec<EasyPostRateRaw>,
    #[serde(default)]
    tracking_code: Option<String>,
    #[serde(default)]
    selected_rate: Option<EasyPostRateRaw>,
    #[serde(default)]
    postage_label: Option<EasyPostLabelRaw>,
}

#[derive(Debug, Deserialize)]
struct EasyPostRateRaw {
    id: String,
    carrier: String,
    service: String,
    rate: Value,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    delivery_days: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct EasyPostLabelRaw {
    label_url: String,
    #[serde(default)]
    label_file_type: Option<String>,
}

impl ShippingAdapter for EasyPostAdapter {
    fn provider_name(&self) -> &'static str {
        "easypost"
    }

    fn create_shipment_and_rates<'a>(
        &'a self,
        req: &'a ShipmentRequest,
    ) -> BoxFuture<'a, AdapterResult<ShipmentQuote>> {
        Box::pin(async move {
            let body = serde_json::json!({
                "shipment": {
                    "reference": req.reference,
                    "from_address": req.from,
                    "to_address": req.to,
                    "parcel": {
                        "length": req.parcel.length_in.to_string(),
                        "width": req.parcel.width_in.to_string(),
                        "height": req.parcel.height_in.to_string(),
                        "weight": req.parcel.weight_oz.to_string(),
                    }
                }
            });

            let mut http_req = self
                .client
                .post(format!("{}/v2/shipments", self.base_url))
                .basic_auth(&self.api_key, Some(""))
                .json(&body);
            if let Some(ref idem) = req.idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }

            let resp = http_req.send().await?;
            let raw: EasyPostShipmentRaw = ensure_success_json("easypost", resp).await?;
            let mut rates = Vec::with_capacity(raw.rates.len());
            for r in raw.rates {
                rates.push(ShippingRate {
                    rate_id: r.id,
                    carrier: r.carrier,
                    service: r.service,
                    rate: parse_json_decimal(&r.rate, "rate")?,
                    currency: r
                        .currency
                        .unwrap_or_else(|| "USD".to_string())
                        .to_ascii_uppercase(),
                    delivery_days: r.delivery_days,
                });
            }
            Ok(ShipmentQuote {
                provider: "easypost".to_string(),
                shipment_id: raw.id,
                rates,
            })
        })
    }

    fn buy_label<'a>(
        &'a self,
        shipment_id: &'a str,
        rate_id: &'a str,
        idempotency_key: Option<&'a str>,
    ) -> BoxFuture<'a, AdapterResult<PurchasedLabel>> {
        Box::pin(async move {
            let mut http_req = self
                .client
                .post(format!("{}/v2/shipments/{shipment_id}/buy", self.base_url))
                .basic_auth(&self.api_key, Some(""))
                .json(&serde_json::json!({ "rate": { "id": rate_id } }));
            if let Some(idem) = idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }

            let resp = http_req.send().await?;
            let raw: EasyPostShipmentRaw = ensure_success_json("easypost", resp).await?;
            let tracking_code = raw.tracking_code.ok_or_else(|| AdapterError::InvalidResponse {
                provider: "easypost".to_string(),
                message: "purchased shipment missing tracking_code".to_string(),
            })?;
            let label = raw.postage_label.ok_or_else(|| AdapterError::InvalidResponse {
                provider: "easypost".to_string(),
                message: "purchased shipment missing postage_label".to_string(),
            })?;
            let selected = raw.selected_rate.ok_or_else(|| AdapterError::InvalidResponse {
                provider: "easypost".to_string(),
                message: "purchased shipment missing selected_rate".to_string(),
            })?;

            Ok(PurchasedLabel {
                provider: "easypost".to_string(),
                shipment_id: raw.id,
                tracking_code,
                carrier: selected.carrier,
                service: selected.service,
                rate: parse_json_decimal(&selected.rate, "selected_rate.rate")?,
                currency: selected
                    .currency
                    .unwrap_or_else(|| "USD".to_string())
                    .to_ascii_uppercase(),
                label_url: label.label_url,
                label_format: label
                    .label_file_type
                    .unwrap_or_else(|| "application/pdf".to_string()),
            })
        })
    }
}

/// Configuration for [`ShipStationAdapter`].
#[derive(Debug, Clone)]
pub struct ShipStationConfig {
    pub base_url: String,
    pub api_key: String,
    pub api_secret: String,
    pub timeout_secs: u64,
}

impl ShipStationConfig {
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        api_secret: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            api_secret: api_secret.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for ShipStation (`POST /shipments/getrates`, `POST /shipments/createlabel`).
#[derive(Debug, Clone)]
pub struct ShipStationAdapter {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    api_secret: String,
}

impl ShipStationAdapter {
    pub fn new(config: ShipStationConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "shipstation")?;
        let api_key = require_secret(&config.api_key, "shipstation", "api_key")?.to_string();
        let api_secret =
            require_secret(&config.api_secret, "shipstation", "api_secret")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_key,
            api_secret,
        })
    }
}

#[derive(Debug, Deserialize)]
struct ShipStationRateRaw {
    #[serde(rename = "serviceName")]
    service_name: String,
    #[serde(rename = "serviceCode")]
    service_code: String,
    #[serde(rename = "shipmentCost")]
    shipment_cost: Value,
    #[serde(rename = "otherCost", default)]
    other_cost: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ShipStationLabelRaw {
    #[serde(rename = "shipmentId")]
    shipment_id: Value,
    #[serde(rename = "trackingNumber")]
    tracking_number: String,
    #[serde(rename = "shipmentCost")]
    shipment_cost: Value,
    #[serde(rename = "labelData")]
    label_data: String,
}

impl ShippingAdapter for ShipStationAdapter {
    fn provider_name(&self) -> &'static str {
        "shipstation"
    }

    fn create_shipment_and_rates<'a>(
        &'a self,
        req: &'a ShipmentRequest,
    ) -> BoxFuture<'a, AdapterResult<ShipmentQuote>> {
        Box::pin(async move {
            let carrier_code = req.carrier.as_deref().unwrap_or("ups");
            let body = serde_json::json!({
                "carrierCode": carrier_code,
                "fromPostalCode": req.from.zip,
                "toState": req.to.state,
                "toCountry": req.to.country,
                "toPostalCode": req.to.zip,
                "toCity": req.to.city,
                "weight": { "value": req.parcel.weight_oz.to_string(), "units": "ounces" },
                "dimensions": {
                    "units": "inches",
                    "length": req.parcel.length_in.to_string(),
                    "width": req.parcel.width_in.to_string(),
                    "height": req.parcel.height_in.to_string(),
                }
            });

            let resp = self
                .client
                .post(format!("{}/shipments/getrates", self.base_url))
                .basic_auth(&self.api_key, Some(&self.api_secret))
                .json(&body)
                .send()
                .await?;
            let raw_rates: Vec<ShipStationRateRaw> = ensure_success_json("shipstation", resp).await?;
            let mut rates = Vec::with_capacity(raw_rates.len());
            for r in raw_rates {
                let base_cost = parse_json_decimal(&r.shipment_cost, "shipmentCost")?;
                let other = r
                    .other_cost
                    .as_ref()
                    .map(|v| parse_json_decimal(v, "otherCost"))
                    .transpose()?
                    .unwrap_or(Decimal::ZERO);
                rates.push(ShippingRate {
                    rate_id: format!("{carrier_code}:{}", r.service_code),
                    carrier: carrier_code.to_string(),
                    service: r.service_name,
                    rate: base_cost + other,
                    currency: "USD".to_string(),
                    delivery_days: None,
                });
            }
            Ok(ShipmentQuote {
                provider: "shipstation".to_string(),
                shipment_id: req
                    .reference
                    .clone()
                    .unwrap_or_else(|| format!("ss-quote-{carrier_code}")),
                rates,
            })
        })
    }

    fn buy_label<'a>(
        &'a self,
        shipment_id: &'a str,
        rate_id: &'a str,
        idempotency_key: Option<&'a str>,
    ) -> BoxFuture<'a, AdapterResult<PurchasedLabel>> {
        Box::pin(async move {
            let (carrier, service_code) = rate_id.split_once(':').unwrap_or(("ups", rate_id));
            let mut http_req = self
                .client
                .post(format!("{}/shipments/createlabel", self.base_url))
                .basic_auth(&self.api_key, Some(&self.api_secret))
                .json(&serde_json::json!({
                    "reference": shipment_id,
                    "carrierCode": carrier,
                    "serviceCode": service_code,
                }));
            if let Some(idem) = idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }
            let resp = http_req.send().await?;
            let raw: ShipStationLabelRaw = ensure_success_json("shipstation", resp).await?;
            Ok(PurchasedLabel {
                provider: "shipstation".to_string(),
                shipment_id: match raw.shipment_id {
                    Value::String(s) => s,
                    other => other.to_string(),
                },
                tracking_code: raw.tracking_number,
                carrier: carrier.to_string(),
                service: service_code.to_string(),
                rate: parse_json_decimal(&raw.shipment_cost, "shipmentCost")?,
                currency: "USD".to_string(),
                label_url: format!("data:application/pdf;base64,{}", raw.label_data),
                label_format: "application/pdf".to_string(),
            })
        })
    }
}

// ============================================================================
// 3. White-Label Communications Adapters (Resend Email & Twilio SMS)
// ============================================================================

/// White-label outbound email request (uses strictly tenant branding, never hardcoded app names).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhiteLabelEmailRequest {
    pub from_name: String,
    pub from_email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub to: Vec<String>,
    pub subject: String,
    pub html_body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

/// Delivery receipt returned by an email or SMS provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDeliveryReceipt {
    pub provider: String,
    pub message_id: String,
    pub status: String,
}

/// Async trait implemented by transactional email adapters.
pub trait EmailAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn send_email<'a>(
        &'a self,
        req: &'a WhiteLabelEmailRequest,
    ) -> BoxFuture<'a, AdapterResult<MessageDeliveryReceipt>>;
}

/// Configuration for [`ResendAdapter`].
#[derive(Debug, Clone)]
pub struct ResendConfig {
    pub base_url: String,
    pub api_key: String,
    pub timeout_secs: u64,
}

impl ResendConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Resend (`POST /emails`) for white-label invoice/quote/payment-link delivery.
#[derive(Debug, Clone)]
pub struct ResendAdapter {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl ResendAdapter {
    pub fn new(config: ResendConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "resend")?;
        let api_key = require_secret(&config.api_key, "resend", "api_key")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_key,
        })
    }
}

#[derive(Debug, Deserialize)]
struct ResendEmailApiResponse {
    id: String,
}

impl EmailAdapter for ResendAdapter {
    fn provider_name(&self) -> &'static str {
        "resend"
    }

    fn send_email<'a>(
        &'a self,
        req: &'a WhiteLabelEmailRequest,
    ) -> BoxFuture<'a, AdapterResult<MessageDeliveryReceipt>> {
        Box::pin(async move {
            if req.to.is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Resend email requires at least one recipient".to_string(),
                ));
            }
            if req.from_email.trim().is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Resend email requires non-empty from_email".to_string(),
                ));
            }
            let from = if req.from_name.trim().is_empty() {
                req.from_email.trim().to_string()
            } else {
                format!("{} <{}>", req.from_name.trim(), req.from_email.trim())
            };

            let mut payload = serde_json::json!({
                "from": from,
                "to": req.to,
                "subject": req.subject,
                "html": req.html_body,
            });
            if let Some(ref reply_to) = req.reply_to {
                payload["reply_to"] = Value::String(reply_to.clone());
            }
            if let Some(ref text) = req.text_body {
                payload["text"] = Value::String(text.clone());
            }
            if !req.tags.is_empty() {
                let tags: Vec<Value> = req
                    .tags
                    .iter()
                    .map(|(k, v)| serde_json::json!({ "name": k, "value": v }))
                    .collect();
                payload["tags"] = Value::Array(tags);
            }

            let mut http_req = self
                .client
                .post(format!("{}/emails", self.base_url))
                .bearer_auth(&self.api_key)
                .json(&payload);
            if let Some(ref idem) = req.idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }

            let resp = http_req.send().await?;
            let raw: ResendEmailApiResponse = ensure_success_json("resend", resp).await?;
            Ok(MessageDeliveryReceipt {
                provider: "resend".to_string(),
                message_id: raw.id,
                status: "queued".to_string(),
            })
        })
    }
}

/// White-label SMS delivery request (e.g., invoice payment link or delivery alert).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmsMessageRequest {
    pub from_number: String,
    pub to_number: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_callback_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// Async trait implemented by SMS delivery adapters.
pub trait SmsAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn send_sms<'a>(
        &'a self,
        req: &'a SmsMessageRequest,
    ) -> BoxFuture<'a, AdapterResult<MessageDeliveryReceipt>>;
}

/// Configuration for [`TwilioAdapter`].
#[derive(Debug, Clone)]
pub struct TwilioConfig {
    pub base_url: String,
    pub account_sid: String,
    pub auth_token: String,
    pub timeout_secs: u64,
}

impl TwilioConfig {
    pub fn new(
        base_url: impl Into<String>,
        account_sid: impl Into<String>,
        auth_token: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            account_sid: account_sid.into(),
            auth_token: auth_token.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Twilio (`POST /2010-04-01/Accounts/{sid}/Messages.json`).
#[derive(Debug, Clone)]
pub struct TwilioAdapter {
    client: reqwest::Client,
    base_url: String,
    account_sid: String,
    auth_token: String,
}

impl TwilioAdapter {
    pub fn new(config: TwilioConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "twilio")?;
        let account_sid =
            require_secret(&config.account_sid, "twilio", "account_sid")?.to_string();
        let auth_token = require_secret(&config.auth_token, "twilio", "auth_token")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            account_sid,
            auth_token,
        })
    }
}

#[derive(Debug, Deserialize)]
struct TwilioMessageApiResponse {
    sid: String,
    status: String,
}

impl SmsAdapter for TwilioAdapter {
    fn provider_name(&self) -> &'static str {
        "twilio"
    }

    fn send_sms<'a>(
        &'a self,
        req: &'a SmsMessageRequest,
    ) -> BoxFuture<'a, AdapterResult<MessageDeliveryReceipt>> {
        Box::pin(async move {
            if req.to_number.trim().is_empty() || req.from_number.trim().is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Twilio SMS requires non-empty from_number and to_number".to_string(),
                ));
            }
            if req.body.trim().is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Twilio SMS body must not be empty".to_string(),
                ));
            }

            let mut form = vec![
                ("From".to_string(), req.from_number.trim().to_string()),
                ("To".to_string(), req.to_number.trim().to_string()),
                ("Body".to_string(), req.body.clone()),
            ];
            if let Some(ref cb) = req.status_callback_url {
                form.push(("StatusCallback".to_string(), cb.clone()));
            }

            let url = format!(
                "{}/2010-04-01/Accounts/{}/Messages.json",
                self.base_url, self.account_sid
            );
            let mut http_req = self
                .client
                .post(url)
                .basic_auth(&self.account_sid, Some(&self.auth_token))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form_urlencode(&form));
            if let Some(ref idem) = req.idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }

            let resp = http_req.send().await?;
            let raw: TwilioMessageApiResponse = ensure_success_json("twilio", resp).await?;
            Ok(MessageDeliveryReceipt {
                provider: "twilio".to_string(),
                message_id: raw.sid,
                status: raw.status,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn dec(s: &str) -> Decimal {
        s.parse().expect("valid decimal")
    }

    #[tokio::test]
    async fn shopify_and_woocommerce_orders_and_hmac_verification() {
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/admin/api/2025-01/orders.json"))
            .and(header("x-shopify-access-token", "shpat_live_01"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "orders": [
                    {
                        "id": 99001,
                        "name": "#1042",
                        "created_at": "2026-06-18T12:00:00Z",
                        "currency": "USD",
                        "subtotal_price": "120.00",
                        "total_tax": "8.40",
                        "total_price": "138.40",
                        "financial_status": "paid",
                        "email": "shopper@example.com",
                        "total_shipping_price_set": { "shop_money": { "amount": "10.00" } },
                        "line_items": [
                            {
                                "sku": "GIZMO-A1",
                                "title": "Precision Gizmo Kit",
                                "quantity": 2,
                                "price": "60.00",
                                "tax_lines": [{ "price": "8.40" }]
                            }
                        ]
                    }
                ]
            })))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/wp-json/wc/v3/orders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "id": 501,
                    "number": "WC-501",
                    "date_created_gmt": "2026-06-18T14:00:00",
                    "currency": "USD",
                    "total": "75.00",
                    "total_tax": "5.00",
                    "shipping_total": "10.00",
                    "status": "completed",
                    "billing": { "email": "woo@example.com" },
                    "line_items": [
                        {
                            "sku": "KIT-02",
                            "name": "Field Calibration Kit",
                            "quantity": 1,
                            "price": "60.00",
                            "total_tax": "5.00"
                        }
                    ]
                }
            ])))
            .mount(&server)
            .await;

        let shopify = ShopifyAdapter::new(ShopifyConfig::new(server.uri(), "shpat_live_01"))
            .expect("shopify");
        let orders = shopify
            .fetch_orders(&CommerceOrdersQuery {
                status: Some("any".to_string()),
                ..Default::default()
            })
            .await
            .expect("shopify orders");
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].order_number, "#1042");
        assert_eq!(orders[0].total_price, dec("138.40"));
        assert_eq!(orders[0].lines[0].sku, "GIZMO-A1");

        // Shopify webhook HMAC verification
        let body = br#"{"id":99001,"financial_status":"paid"}"#;
        let hmac = sign_shopify_webhook("shpss_secret_key", body).expect("sign shopify");
        verify_shopify_webhook("shpss_secret_key", &hmac, body).expect("valid shopify hmac");
        assert!(verify_shopify_webhook("shpss_secret_key", "bad_sig==", body).is_err());

        let woo =
            WooCommerceAdapter::new(WooCommerceConfig::new(server.uri(), "ck_1", "cs_1"))
                .expect("woo");
        let woo_orders = woo
            .fetch_orders(&CommerceOrdersQuery::default())
            .await
            .expect("woo orders");
        assert_eq!(woo_orders.len(), 1);
        assert_eq!(woo_orders[0].subtotal, dec("60.00"));
    }

    #[tokio::test]
    async fn easypost_and_shipstation_rates_and_label_purchase() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/v2/shipments"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": "shp_ep_101",
                "rates": [
                    {
                        "id": "rate_ups_grd",
                        "carrier": "UPS",
                        "service": "Ground",
                        "rate": "14.85",
                        "currency": "USD",
                        "delivery_days": 3
                    }
                ]
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v2/shipments/shp_ep_101/buy"))
            .and(body_partial_json(json!({ "rate": { "id": "rate_ups_grd" } })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "shp_ep_101",
                "tracking_code": "1Z999AA10123456784",
                "selected_rate": {
                    "id": "rate_ups_grd",
                    "carrier": "UPS",
                    "service": "Ground",
                    "rate": "14.85",
                    "currency": "USD"
                },
                "postage_label": {
                    "label_url": "https://easypost-files.s3.amazonaws.com/label-101.pdf",
                    "label_file_type": "application/pdf"
                }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/shipments/getrates"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "serviceName": "UPS Ground",
                    "serviceCode": "ups_ground",
                    "shipmentCost": 13.50,
                    "otherCost": 1.00
                }
            ])))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/shipments/createlabel"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "shipmentId": 7701,
                "trackingNumber": "1Z888BB20987654321",
                "shipmentCost": 14.50,
                "labelData": "JVBERi0xLjQK"
            })))
            .mount(&server)
            .await;

        let req = ShipmentRequest {
            from: ShippingAddress {
                name: "Owen Precision CNC".to_string(),
                company: Some("Owen Precision CNC LLC".to_string()),
                street1: "500 Industrial Pkwy".to_string(),
                street2: None,
                city: "Columbus".to_string(),
                state: "OH".to_string(),
                zip: "43215".to_string(),
                country: "US".to_string(),
                phone: None,
            },
            to: ShippingAddress {
                name: "Receiving Dock".to_string(),
                company: None,
                street1: "200 Customer Way".to_string(),
                street2: None,
                city: "Chicago".to_string(),
                state: "IL".to_string(),
                zip: "60607".to_string(),
                country: "US".to_string(),
                phone: None,
            },
            parcel: ParcelSpec {
                length_in: dec("12"),
                width_in: dec("10"),
                height_in: dec("6"),
                weight_oz: dec("64"),
            },
            reference: Some("SO-2026-88".to_string()),
            carrier: Some("ups".to_string()),
            service: None,
            idempotency_key: Some("ship-88".to_string()),
        };

        let ep = EasyPostAdapter::new(EasyPostConfig::new(server.uri(), "EZAK_live_key"))
            .expect("easypost");
        let quote = ep
            .create_shipment_and_rates(&req)
            .await
            .expect("ep rates");
        assert_eq!(quote.shipment_id, "shp_ep_101");
        assert_eq!(quote.rates[0].rate, dec("14.85"));

        let label = ep
            .buy_label("shp_ep_101", "rate_ups_grd", Some("buy-88"))
            .await
            .expect("ep label");
        assert_eq!(label.tracking_code, "1Z999AA10123456784");

        let ss = ShipStationAdapter::new(ShipStationConfig::new(
            server.uri(),
            "ss_key",
            "ss_secret",
        ))
        .expect("shipstation");
        let ss_quote = ss.create_shipment_and_rates(&req).await.expect("ss rates");
        assert_eq!(ss_quote.rates[0].rate, dec("14.50"));
        let ss_label = ss
            .buy_label("SO-2026-88", &ss_quote.rates[0].rate_id, None)
            .await
            .expect("ss label");
        assert_eq!(ss_label.tracking_code, "1Z888BB20987654321");
    }

    #[tokio::test]
    async fn resend_email_and_twilio_sms_white_label_delivery() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/emails"))
            .and(header("authorization", "Bearer re_live_key"))
            .and(header("idempotency-key", "email-inv-404"))
            .and(body_partial_json(json!({
                "from": "Devon Lawn & Turf <billing@devonlawn.example>",
                "subject": "Invoice #404 from Devon Lawn & Turf"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "email_resend_9001"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/2010-04-01/Accounts/AC_TEST_SID/Messages.json"))
            .and(body_string_contains("From=%2B14025550100"))
            .and(body_string_contains("To=%2B14025550199"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "sid": "SM_TWILIO_777",
                "status": "queued"
            })))
            .mount(&server)
            .await;

        let resend = ResendAdapter::new(ResendConfig::new(server.uri(), "re_live_key"))
            .expect("resend");
        let email_rcpt = resend
            .send_email(&WhiteLabelEmailRequest {
                from_name: "Devon Lawn & Turf".to_string(),
                from_email: "billing@devonlawn.example".to_string(),
                reply_to: Some("devon@devonlawn.example".to_string()),
                to: vec!["client@homeowner.example".to_string()],
                subject: "Invoice #404 from Devon Lawn & Turf".to_string(),
                html_body: "<p>Pay online: https://checkout.stripe.com/c/pay/cs_live_1</p>"
                    .to_string(),
                text_body: Some("Pay online: https://checkout.stripe.com/c/pay/cs_live_1".into()),
                idempotency_key: Some("email-inv-404".to_string()),
                tags: BTreeMap::from([("invoice".to_string(), "INV-404".to_string())]),
            })
            .await
            .expect("resend email");
        assert_eq!(email_rcpt.message_id, "email_resend_9001");

        let twilio = TwilioAdapter::new(TwilioConfig::new(
            server.uri(),
            "AC_TEST_SID",
            "twilio_auth_tok",
        ))
        .expect("twilio");
        let sms_rcpt = twilio
            .send_sms(&SmsMessageRequest {
                from_number: "+14025550100".to_string(),
                to_number: "+14025550199".to_string(),
                body: "Devon Lawn & Turf: Invoice #404 ready https://checkout.stripe.com/c/pay/cs_live_1"
                    .to_string(),
                status_callback_url: None,
                idempotency_key: Some("sms-404".to_string()),
            })
            .await
            .expect("twilio sms");
        assert_eq!(sms_rcpt.message_id, "SM_TWILIO_777");
        assert_eq!(sms_rcpt.status, "queued");
    }
}
