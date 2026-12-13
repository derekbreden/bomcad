//! External async HTTP adapters for Wave 3 Bomcad integrations:
//! - [`banking`]: Plaid & Teller live bank feed adapters with credit-card vs depository sign normalization.
//! - [`payments`]: Stripe Connect, Square Checkout, AutoPay, and 94-character ACH NACHA file generator.
//! - [`tax`]: Avalara AvaTax, TaxJar, Stripe Tax, and 50-state+DC Economic Nexus tracker.
//! - [`payroll_taxforms`]: Gusto & ADP payroll sync (strictly routing employer taxes to `2230`,
//!   never `2200`) and IRS 1099-NEC/1099-MISC IRIS CSV & XML exporters.
//! - [`commerce_shipping_comms`]: Shopify/WooCommerce, EasyPost/ShipStation, and Resend/Twilio.
//! - [`statutory_transports`]: Live async HTTP transports for Peppol AS4, Mexico SAT PAC,
//!   Italy SDI, Brazil SEFAZ, and India NIC IRP.

pub mod banking;
pub mod commerce_shipping_comms;
pub mod payments;
pub mod payroll_taxforms;
pub mod statutory_transports;
pub mod tax;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as B64_STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Object-safe boxed future used by async adapter traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Canonical error type returned by all external integration adapters.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("integration '{adapter}' is not configured: {reason}")]
    NotConfigured { adapter: String, reason: String },

    #[error("invalid adapter input: {0}")]
    InvalidInput(String),

    #[error("HTTP transport failure: {0}")]
    HttpTransport(#[from] reqwest::Error),

    #[error("{provider} returned HTTP {status}: {body}")]
    UpstreamStatus {
        provider: String,
        status: u16,
        body: String,
    },

    #[error("{provider} returned an invalid response: {message}")]
    InvalidResponse { provider: String, message: String },

    #[error("webhook signature verification failed: {0}")]
    SignatureVerification(String),

    #[error("checksum validation failed: {0}")]
    ChecksumValidation(String),

    #[error("serialization error: {0}")]
    Serialization(String),

    #[error("domain error: {0}")]
    Domain(#[from] bomcad_erp_core::ErpError),
}

/// Convenience result alias for integration adapters.
pub type AdapterResult<T> = Result<T, AdapterError>;

/// Default HTTP request timeout in seconds for external adapter calls.
pub const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 30;

type HmacSha256 = Hmac<Sha256>;

/// Builds a bounded `reqwest::Client` suitable for external adapter calls.
pub fn build_http_client(timeout_secs: u64) -> AdapterResult<reqwest::Client> {
    let clamped = timeout_secs.clamp(1, 300);
    reqwest::Client::builder()
        .timeout(Duration::from_secs(clamped))
        .user_agent("bomcad-integrations/0.1")
        .build()
        .map_err(AdapterError::HttpTransport)
}

/// Validates and normalizes an adapter base URL (must begin with `http://` or `https://`).
pub fn normalize_base_url(raw: &str, adapter: &str) -> AdapterResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AdapterError::NotConfigured {
            adapter: adapter.to_string(),
            reason: "base_url must not be empty".to_string(),
        });
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(AdapterError::InvalidInput(format!(
            "{adapter} base_url must start with http:// or https://"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validates that a required credential string is non-empty.
pub fn require_secret<'a>(raw: &'a str, adapter: &str, field: &str) -> AdapterResult<&'a str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::NotConfigured {
            adapter: adapter.to_string(),
            reason: format!("missing required credential '{field}'"),
        });
    }
    Ok(trimmed)
}

/// Computes SHA-256 hex digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Computes raw 32-byte HMAC-SHA256.
pub fn hmac_sha256_bytes(secret: &[u8], payload: &[u8]) -> AdapterResult<[u8; 32]> {
    if secret.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "webhook secret must not be empty".to_string(),
        ));
    }
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| AdapterError::SignatureVerification(format!("invalid HMAC key: {e}")))?;
    mac.update(payload);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// Computes lowercase hex-encoded HMAC-SHA256.
pub fn hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> AdapterResult<String> {
    Ok(hex::encode(hmac_sha256_bytes(secret, payload)?))
}

/// Computes standard Base64-encoded HMAC-SHA256.
pub fn hmac_sha256_base64(secret: &[u8], payload: &[u8]) -> AdapterResult<String> {
    Ok(B64_STANDARD.encode(hmac_sha256_bytes(secret, payload)?))
}

/// Computes URL-safe no-pad Base64-encoded HMAC-SHA256 (for HS256 JWT signatures).
pub fn hmac_sha256_base64url(secret: &[u8], payload: &[u8]) -> AdapterResult<String> {
    Ok(URL_SAFE_NO_PAD.encode(hmac_sha256_bytes(secret, payload)?))
}

/// Constant-time verification of a hex-encoded HMAC-SHA256 signature.
pub fn verify_hmac_sha256_hex(
    secret: &[u8],
    payload: &[u8],
    signature_hex: &str,
) -> AdapterResult<()> {
    if secret.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "webhook secret must not be empty".to_string(),
        ));
    }
    let trimmed = signature_hex.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "missing hex signature".to_string(),
        ));
    }
    let expected = hex::decode(trimmed)
        .map_err(|_| AdapterError::SignatureVerification("malformed hex signature".to_string()))?;
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| AdapterError::SignatureVerification(format!("invalid HMAC key: {e}")))?;
    mac.update(payload);
    mac.verify_slice(&expected)
        .map_err(|_| AdapterError::SignatureVerification("HMAC-SHA256 mismatch".to_string()))
}

/// Constant-time verification of a Base64-encoded HMAC-SHA256 signature.
pub fn verify_hmac_sha256_base64(
    secret: &[u8],
    payload: &[u8],
    signature_b64: &str,
) -> AdapterResult<()> {
    if secret.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "webhook secret must not be empty".to_string(),
        ));
    }
    let trimmed = signature_b64.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "missing base64 signature".to_string(),
        ));
    }
    let expected = B64_STANDARD.decode(trimmed).map_err(|_| {
        AdapterError::SignatureVerification("malformed base64 signature".to_string())
    })?;
    let mut mac = HmacSha256::new_from_slice(secret)
        .map_err(|e| AdapterError::SignatureVerification(format!("invalid HMAC key: {e}")))?;
    mac.update(payload);
    mac.verify_slice(&expected)
        .map_err(|_| AdapterError::SignatureVerification("HMAC-SHA256 mismatch".to_string()))
}

/// Constant-time byte-slice equality comparison.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Percent-encodes a single `application/x-www-form-urlencoded` component.
pub fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{other:02X}");
            }
        }
    }
    out
}

/// Encodes key-value pairs as `application/x-www-form-urlencoded`.
pub fn form_urlencode(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode_component(k), url_encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Escapes XML text/attribute content safely.
pub fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Parses a `serde_json::Value` (number or string) into an exact [`Decimal`] without binary float drift.
pub fn parse_json_decimal(val: &serde_json::Value, field: &str) -> AdapterResult<Decimal> {
    match val {
        serde_json::Value::String(s) => s
            .trim()
            .parse::<Decimal>()
            .map_err(|e| AdapterError::InvalidResponse {
                provider: "json".to_string(),
                message: format!("invalid decimal string for '{field}': {e}"),
            }),
        serde_json::Value::Number(n) => {
            n.to_string()
                .parse::<Decimal>()
                .map_err(|e| AdapterError::InvalidResponse {
                    provider: "json".to_string(),
                    message: format!("invalid decimal number for '{field}': {e}"),
                })
        }
        other => Err(AdapterError::InvalidResponse {
            provider: "json".to_string(),
            message: format!("expected decimal string or number for '{field}', got {other}"),
        }),
    }
}

/// Converts a positive/signed dollar amount into integer minor units (cents, 2 decimal places).
pub fn decimal_to_cents(amount: Decimal) -> AdapterResult<i64> {
    let scaled = (amount * Decimal::from(100)).round_dp(0);
    scaled
        .to_string()
        .parse::<i64>()
        .map_err(|e| AdapterError::InvalidInput(format!("amount out of i64 cent range: {e}")))
}

/// Converts integer minor units (cents) into an exact 2-decimal-place [`Decimal`].
pub fn cents_to_decimal(cents: i64) -> Decimal {
    Decimal::new(cents, 2)
}

/// Rejects fake placeholder payment checkout URLs such as `checkout.sandbox.local`.
pub fn reject_fake_checkout_url(provider: &str, url: &str) -> AdapterResult<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::InvalidResponse {
            provider: provider.to_string(),
            message: "checkout URL must not be empty".to_string(),
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("checkout.sandbox.local")
        || !(lower.starts_with("https://") || lower.starts_with("http://"))
    {
        return Err(AdapterError::InvalidResponse {
            provider: provider.to_string(),
            message: format!("rejected invalid or placeholder checkout URL '{trimmed}'"),
        });
    }
    Ok(trimmed.to_string())
}

/// Reads a `reqwest::Response`, returning `AdapterError::UpstreamStatus` for any non-2xx status
/// (never silently swallowing HTTP errors).
pub async fn ensure_success_json<T: for<'de> Deserialize<'de>>(
    provider: &str,
    resp: reqwest::Response,
) -> AdapterResult<T> {
    let status = resp.status();
    let body = resp.text().await.map_err(AdapterError::HttpTransport)?;
    if !status.is_success() {
        let preview: String = body.chars().take(512).collect();
        return Err(AdapterError::UpstreamStatus {
            provider: provider.to_string(),
            status: status.as_u16(),
            body: preview,
        });
    }
    serde_json::from_str::<T>(&body).map_err(|e| AdapterError::InvalidResponse {
        provider: provider.to_string(),
        message: format!("failed to parse JSON response: {e}"),
    })
}

/// Public, secret-free readiness entry for an integration adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterStatusEntry {
    pub id: String,
    pub name: String,
    pub category: String,
    pub mode: String,
    pub configured: bool,
    pub webhook_configured: bool,
    pub notes: String,
}

/// Returns the catalog of all supported Wave 3 adapters with readiness evaluated from `env_lookup`
/// (never exposing any secret, token, key, or host filesystem path).
pub fn build_adapter_status_catalog<F>(env_present: F) -> Vec<AdapterStatusEntry>
where
    F: Fn(&str) -> bool,
{
    vec![
        AdapterStatusEntry {
            id: "plaid".to_string(),
            name: "Plaid Bank Feed".to_string(),
            category: "banking".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_PLAID_CLIENT_ID") && env_present("BOMCAD_PLAID_SECRET"),
            webhook_configured: env_present("BOMCAD_PLAID_WEBHOOK_SECRET"),
            notes: "POST /link/token/create, POST /transactions/sync cursor pagination, Plaid-Verification webhook".to_string(),
        },
        AdapterStatusEntry {
            id: "teller".to_string(),
            name: "Teller Bank Feed".to_string(),
            category: "banking".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_TELLER_ACCESS_TOKEN"),
            webhook_configured: false,
            notes: "GET /accounts, GET /accounts/{id}/transactions with depository/credit-card sign normalization".to_string(),
        },
        AdapterStatusEntry {
            id: "stripe".to_string(),
            name: "Stripe Connect & AutoPay".to_string(),
            category: "payments".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_STRIPE_SECRET_KEY"),
            webhook_configured: env_present("BOMCAD_STRIPE_WEBHOOK_SECRET"),
            notes: "POST /v1/checkout/sessions, SetupIntent/PaymentIntent AutoPay, balance txns/payouts, Stripe-Signature HMAC".to_string(),
        },
        AdapterStatusEntry {
            id: "square".to_string(),
            name: "Square Online Checkout".to_string(),
            category: "payments".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_SQUARE_ACCESS_TOKEN") && env_present("BOMCAD_SQUARE_LOCATION_ID"),
            webhook_configured: env_present("BOMCAD_SQUARE_WEBHOOK_SIGNATURE_KEY"),
            notes: "POST /v2/online-checkout/payment-links with tip routing to GL 2250 and HMAC webhook verification".to_string(),
        },
        AdapterStatusEntry {
            id: "ach_nacha".to_string(),
            name: "ACH NACHA Batch Generator".to_string(),
            category: "payments".to_string(),
            mode: "deterministic_local".to_string(),
            configured: true,
            webhook_configured: false,
            notes: "94-character NACHA file generator (PPD/CCD) with ABA Mod-10 checksums and 10-line block padding".to_string(),
        },
        AdapterStatusEntry {
            id: "avalara".to_string(),
            name: "Avalara AvaTax".to_string(),
            category: "tax".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_AVALARA_ACCOUNT_ID") && env_present("BOMCAD_AVALARA_LICENSE_KEY"),
            webhook_configured: false,
            notes: "POST /api/v2/transactions/create (fail-closed in live mode; explicit offline bounded US tax mode)".to_string(),
        },
        AdapterStatusEntry {
            id: "taxjar".to_string(),
            name: "TaxJar Sales Tax".to_string(),
            category: "tax".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_TAXJAR_API_TOKEN"),
            webhook_configured: false,
            notes: "POST /v2/taxes (fail-closed in live mode; explicit offline bounded US tax mode)".to_string(),
        },
        AdapterStatusEntry {
            id: "stripe_tax".to_string(),
            name: "Stripe Tax".to_string(),
            category: "tax".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_STRIPE_SECRET_KEY"),
            webhook_configured: false,
            notes: "POST /v1/tax/calculations (fail-closed in live mode; explicit offline bounded US tax mode)".to_string(),
        },
        AdapterStatusEntry {
            id: "economic_nexus".to_string(),
            name: "50-State Economic Nexus Tracker".to_string(),
            category: "tax".to_string(),
            mode: "deterministic_local".to_string(),
            configured: true,
            webhook_configured: false,
            notes: "Trailing-12-month and calendar-year economic nexus alerts (Safe / Approaching >=80% / Exceeded) across 50 states + DC".to_string(),
        },
        AdapterStatusEntry {
            id: "gusto".to_string(),
            name: "Gusto Payroll Sync".to_string(),
            category: "payroll".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_GUSTO_ACCESS_TOKEN"),
            webhook_configured: false,
            notes: "GET /v1/companies/{id}/payrolls routing employer payroll taxes strictly to GL 2230 (never 2200)".to_string(),
        },
        AdapterStatusEntry {
            id: "adp".to_string(),
            name: "ADP Payroll Sync".to_string(),
            category: "payroll".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_ADP_ACCESS_TOKEN"),
            webhook_configured: false,
            notes: "ADP payroll run normalization routing employer payroll taxes strictly to GL 2230 (never 2200)".to_string(),
        },
        AdapterStatusEntry {
            id: "irs_1099_iris".to_string(),
            name: "IRS 1099-NEC/MISC IRIS Exporter".to_string(),
            category: "taxforms".to_string(),
            mode: "deterministic_local".to_string(),
            configured: true,
            webhook_configured: false,
            notes: "IRS IRIS CSV & XML exporter enforcing $600 threshold, excluding card/1099-K payments, and validating TINs".to_string(),
        },
        AdapterStatusEntry {
            id: "shopify".to_string(),
            name: "Shopify Admin API".to_string(),
            category: "commerce".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_SHOPIFY_ACCESS_TOKEN") && env_present("BOMCAD_SHOPIFY_BASE_URL"),
            webhook_configured: env_present("BOMCAD_SHOPIFY_WEBHOOK_SECRET"),
            notes: "GET /admin/api/2025-01/orders.json and X-Shopify-Hmac-Sha256 webhook verification".to_string(),
        },
        AdapterStatusEntry {
            id: "woocommerce".to_string(),
            name: "WooCommerce REST API".to_string(),
            category: "commerce".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_WOOCOMMERCE_CONSUMER_KEY")
                && env_present("BOMCAD_WOOCOMMERCE_CONSUMER_SECRET")
                && env_present("BOMCAD_WOOCOMMERCE_BASE_URL"),
            webhook_configured: env_present("BOMCAD_WOOCOMMERCE_WEBHOOK_SECRET"),
            notes: "GET /wp-json/wc/v3/orders and X-WC-Webhook-Signature verification".to_string(),
        },
        AdapterStatusEntry {
            id: "easypost".to_string(),
            name: "EasyPost Shipping".to_string(),
            category: "shipping".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_EASYPOST_API_KEY"),
            webhook_configured: false,
            notes: "POST /v2/shipments rate quoting and label purchase".to_string(),
        },
        AdapterStatusEntry {
            id: "shipstation".to_string(),
            name: "ShipStation Shipping".to_string(),
            category: "shipping".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_SHIPSTATION_API_KEY") && env_present("BOMCAD_SHIPSTATION_API_SECRET"),
            webhook_configured: false,
            notes: "Rate quoting and shipping label creation".to_string(),
        },
        AdapterStatusEntry {
            id: "resend".to_string(),
            name: "Resend Transactional Email".to_string(),
            category: "comms".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_RESEND_API_KEY"),
            webhook_configured: false,
            notes: "POST /emails white-label invoice, quote, and payment-link delivery".to_string(),
        },
        AdapterStatusEntry {
            id: "twilio".to_string(),
            name: "Twilio SMS".to_string(),
            category: "comms".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_TWILIO_ACCOUNT_SID") && env_present("BOMCAD_TWILIO_AUTH_TOKEN"),
            webhook_configured: false,
            notes: "POST /2010-04-01/Accounts/{sid}/Messages.json white-label SMS delivery".to_string(),
        },
        AdapterStatusEntry {
            id: "peppol_as4".to_string(),
            name: "Peppol AS4 Access Point".to_string(),
            category: "statutory_transport".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_PEPPOL_BASE_URL") && env_present("BOMCAD_PEPPOL_API_TOKEN"),
            webhook_configured: false,
            notes: "EN 16931 / XRechnung / Factur-X AS4 submission".to_string(),
        },
        AdapterStatusEntry {
            id: "mexico_sat_pac".to_string(),
            name: "Mexico SAT PAC (CFDI 4.0)".to_string(),
            category: "statutory_transport".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_SAT_PAC_BASE_URL") && env_present("BOMCAD_SAT_PAC_API_KEY"),
            webhook_configured: false,
            notes: "CFDI 4.0 timbrado and CancelaCFD cancellation".to_string(),
        },
        AdapterStatusEntry {
            id: "italy_sdi".to_string(),
            name: "Italy SDI (FatturaPA)".to_string(),
            category: "statutory_transport".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_ITALY_SDI_BASE_URL") && env_present("BOMCAD_ITALY_SDI_API_TOKEN"),
            webhook_configured: false,
            notes: "FatturaPA XML transmission and delivery receipt tracking".to_string(),
        },
        AdapterStatusEntry {
            id: "brazil_sefaz".to_string(),
            name: "Brazil SEFAZ (NF-e 4.00)".to_string(),
            category: "statutory_transport".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_BRAZIL_SEFAZ_BASE_URL") && env_present("BOMCAD_BRAZIL_SEFAZ_API_TOKEN"),
            webhook_configured: false,
            notes: "NF-e 4.00 authorization protocol (cStat=100)".to_string(),
        },
        AdapterStatusEntry {
            id: "india_nic_irp".to_string(),
            name: "India NIC IRP (GST e-Invoice)".to_string(),
            category: "statutory_transport".to_string(),
            mode: "live_http".to_string(),
            configured: env_present("BOMCAD_INDIA_NIC_BASE_URL") && env_present("BOMCAD_INDIA_NIC_AUTH_TOKEN"),
            webhook_configured: false,
            notes: "GST e-Invoice IRN and SignedInvoice/SignedQRCode generation".to_string(),
        },
    ]
}
