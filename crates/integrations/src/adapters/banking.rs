//! Live async HTTP bank feed adapters for **Plaid** and **Teller**.
//!
//! Sign normalization guarantees (matching `bomcad_books::StatementSignConvention`):
//! - **Depository (`BankChecking`)**: deposits/inflows are positive (`+630.00`), withdrawals/expenses
//!   are negative (`-125.00`).
//!   - Plaid reports outflows positive and inflows negative -> depository amounts are negated.
//!   - Teller reports inflows positive and outflows negative -> depository amounts keep their sign.
//! - **Credit Card (`CreditCard`)**: purchases/charges are positive (`+74.20` Chase Ink diesel),
//!   payments/credits are negative (`-333.25`).
//!   - Plaid reports purchases positive and payments negative -> credit-card amounts are preserved
//!     as-is (NEVER inverting Chase Ink diesel purchases!).
//!   - Teller reports debits/purchases negative and credits/payments positive -> credit-card amounts
//!     are negated so purchases become positive expenses and payments become negative.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bomcad_books::{RawStatementLine, StatementSignConvention};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::{
    AdapterError, AdapterResult, BoxFuture, DEFAULT_HTTP_TIMEOUT_SECS, build_http_client,
    constant_time_eq, ensure_success_json, hmac_sha256_base64url, hmac_sha256_hex,
    normalize_base_url, parse_json_decimal, require_secret, sha256_hex, verify_hmac_sha256_hex,
};

/// Official Plaid production API base URL.
pub const PLAID_PRODUCTION_BASE_URL: &str = "https://production.plaid.com";
/// Official Plaid sandbox API base URL.
pub const PLAID_SANDBOX_BASE_URL: &str = "https://sandbox.plaid.com";
/// Official Teller API base URL.
pub const TELLER_PRODUCTION_BASE_URL: &str = "https://api.teller.io";

/// Maximum cursor pages fetched per `sync_transactions` invocation to prevent infinite loops.
const MAX_SYNC_PAGES: usize = 100;

/// Bank account classification governing canonical sign normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BankAccountKind {
    Depository,
    CreditCard,
}

impl BankAccountKind {
    pub fn sign_convention(self) -> StatementSignConvention {
        match self {
            Self::Depository => StatementSignConvention::BankChecking,
            Self::CreditCard => StatementSignConvention::CreditCard,
        }
    }
}

/// Normalized bank or credit-card account returned by a live bank feed provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankFeedAccount {
    pub provider: String,
    pub account_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
    pub kind: BankAccountKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
    pub currency: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub current_balance: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub available_balance: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub institution_name: Option<String>,
}

/// Canonical bank/card transaction line normalized to Bomcad's [`StatementSignConvention`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalBankTransaction {
    pub provider: String,
    pub external_id: String,
    pub account_id: String,
    pub date: NaiveDate,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merchant_name: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub sign_convention: StatementSignConvention,
    pub pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_pending_id: Option<String>,
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_number: Option<String>,
    pub currency: String,
}

impl CanonicalBankTransaction {
    /// Converts into a [`RawStatementLine`] directly consumable by `bomcad-books` reconciliation.
    pub fn to_raw_statement_line(&self) -> RawStatementLine {
        RawStatementLine {
            date: self.date,
            external_id: Some(self.external_id.clone()),
            description: self.description.clone(),
            amount: self.amount,
            pending: self.pending,
            replaces_pending_id: self.replaces_pending_id.clone(),
            removed: self.removed,
            check_number: self.check_number.clone(),
        }
    }
}

/// Request to create a Plaid Link token for interactive bank onboarding.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkTokenRequest {
    pub client_name: String,
    pub user_id: String,
    #[serde(default = "default_plaid_products")]
    pub products: Vec<String>,
    #[serde(default = "default_country_codes")]
    pub country_codes: Vec<String>,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,
}

fn default_plaid_products() -> Vec<String> {
    vec!["transactions".to_string()]
}

fn default_country_codes() -> Vec<String> {
    vec!["US".to_string()]
}

fn default_language() -> String {
    "en".to_string()
}

/// Response from Plaid `POST /link/token/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkTokenResponse {
    pub link_token: String,
    pub expiration: String,
    pub request_id: String,
}

/// Request to incrementally synchronize transactions from a bank feed adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BankSyncRequest {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub account_kind: BankAccountKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// Result of synchronizing one or more paginated feed pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankSyncResponse {
    pub provider: String,
    pub transactions: Vec<CanonicalBankTransaction>,
    pub removed_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub pages_fetched: usize,
}

/// Async trait implemented by live bank-feed providers (Plaid, Teller).
pub trait BankFeedAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn list_accounts<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, AdapterResult<Vec<BankFeedAccount>>>;

    fn sync_transactions<'a>(
        &'a self,
        req: &'a BankSyncRequest,
    ) -> BoxFuture<'a, AdapterResult<BankSyncResponse>>;
}

// ============================================================================
// Plaid Adapter
// ============================================================================

/// Configuration for [`PlaidAdapter`].
#[derive(Debug, Clone)]
pub struct PlaidConfig {
    pub base_url: String,
    pub client_id: String,
    pub secret: String,
    pub webhook_secret: Option<String>,
    pub timeout_secs: u64,
}

impl PlaidConfig {
    pub fn new(
        base_url: impl Into<String>,
        client_id: impl Into<String>,
        secret: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            client_id: client_id.into(),
            secret: secret.into(),
            webhook_secret: None,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }

    pub fn with_webhook_secret(mut self, secret: impl Into<String>) -> Self {
        self.webhook_secret = Some(secret.into());
        self
    }
}

/// Live async HTTP adapter for Plaid (`/link/token/create`, `/accounts/get`, `/transactions/sync`).
#[derive(Debug, Clone)]
pub struct PlaidAdapter {
    client: reqwest::Client,
    base_url: String,
    client_id: String,
    secret: String,
}

impl PlaidAdapter {
    pub fn new(config: PlaidConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "plaid")?;
        let client_id = require_secret(&config.client_id, "plaid", "client_id")?.to_string();
        let secret = require_secret(&config.secret, "plaid", "secret")?.to_string();
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            client_id,
            secret,
        })
    }

    /// Calls `POST /link/token/create` to obtain a short-lived Link token.
    pub async fn create_link_token(
        &self,
        req: &LinkTokenRequest,
    ) -> AdapterResult<LinkTokenResponse> {
        if req.user_id.trim().is_empty() {
            return Err(AdapterError::InvalidInput(
                "Plaid Link token request requires non-empty user_id".to_string(),
            ));
        }
        let mut payload = serde_json::json!({
            "client_id": self.client_id,
            "secret": self.secret,
            "client_name": req.client_name,
            "user": { "client_user_id": req.user_id },
            "products": req.products,
            "country_codes": req.country_codes,
            "language": req.language,
        });
        if let Some(ref webhook) = req.webhook_url {
            payload["webhook"] = Value::String(webhook.clone());
        }

        let resp = self
            .client
            .post(format!("{}/link/token/create", self.base_url))
            .json(&payload)
            .send()
            .await?;

        let raw: PlaidLinkTokenApiResponse = ensure_success_json("plaid", resp).await?;
        Ok(LinkTokenResponse {
            link_token: raw.link_token,
            expiration: raw.expiration,
            request_id: raw.request_id,
        })
    }

    /// Normalizes a Plaid raw transaction amount into Bomcad's canonical sign convention:
    /// - Depository (`BankChecking`): Plaid positive = outflow -> negate (`-raw`).
    /// - Credit Card (`CreditCard`): Plaid positive = purchase/charge -> preserve (`raw`),
    ///   NEVER inverting Chase Ink diesel purchases!
    pub fn normalize_amount(raw_amount: Decimal, kind: BankAccountKind) -> Decimal {
        match kind {
            BankAccountKind::Depository => -raw_amount,
            BankAccountKind::CreditCard => raw_amount,
        }
    }
}

#[derive(Debug, Deserialize)]
struct PlaidLinkTokenApiResponse {
    link_token: String,
    expiration: String,
    request_id: String,
}

#[derive(Debug, Deserialize)]
struct PlaidAccountsApiResponse {
    accounts: Vec<PlaidAccountRaw>,
}

#[derive(Debug, Deserialize)]
struct PlaidAccountRaw {
    account_id: String,
    name: String,
    #[serde(default)]
    mask: Option<String>,
    #[serde(rename = "type")]
    account_type: String,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    balances: PlaidBalancesRaw,
}

#[derive(Debug, Default, Deserialize)]
struct PlaidBalancesRaw {
    #[serde(default)]
    current: Option<Value>,
    #[serde(default)]
    available: Option<Value>,
    #[serde(default)]
    iso_currency_code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlaidTransactionsSyncApiResponse {
    #[serde(default)]
    added: Vec<PlaidTransactionRaw>,
    #[serde(default)]
    modified: Vec<PlaidTransactionRaw>,
    #[serde(default)]
    removed: Vec<PlaidRemovedTransactionRaw>,
    next_cursor: String,
    has_more: bool,
}

#[derive(Debug, Deserialize)]
struct PlaidTransactionRaw {
    transaction_id: String,
    account_id: String,
    date: String,
    amount: Value,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    merchant_name: Option<String>,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    pending_transaction_id: Option<String>,
    #[serde(default)]
    check_number: Option<String>,
    #[serde(default)]
    iso_currency_code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlaidRemovedTransactionRaw {
    transaction_id: String,
}

fn map_plaid_account_kind(account_type: &str) -> BankAccountKind {
    if account_type.eq_ignore_ascii_case("credit") {
        BankAccountKind::CreditCard
    } else {
        BankAccountKind::Depository
    }
}

fn normalize_plaid_tx(
    raw: PlaidTransactionRaw,
    kind: BankAccountKind,
) -> AdapterResult<CanonicalBankTransaction> {
    let date = NaiveDate::parse_from_str(&raw.date, "%Y-%m-%d").map_err(|e| {
        AdapterError::InvalidResponse {
            provider: "plaid".to_string(),
            message: format!("invalid transaction date '{}': {e}", raw.date),
        }
    })?;
    let raw_amt = parse_json_decimal(&raw.amount, "amount")?;
    let canonical_amt = PlaidAdapter::normalize_amount(raw_amt, kind);
    let description = raw
        .name
        .clone()
        .or_else(|| raw.merchant_name.clone())
        .unwrap_or_else(|| "Plaid transaction".to_string());

    Ok(CanonicalBankTransaction {
        provider: "plaid".to_string(),
        external_id: raw.transaction_id,
        account_id: raw.account_id,
        date,
        description,
        merchant_name: raw.merchant_name,
        amount: canonical_amt,
        sign_convention: kind.sign_convention(),
        pending: raw.pending,
        replaces_pending_id: raw.pending_transaction_id,
        removed: false,
        check_number: raw
            .check_number
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        currency: raw
            .iso_currency_code
            .unwrap_or_else(|| "USD".to_string())
            .to_ascii_uppercase(),
    })
}

impl BankFeedAdapter for PlaidAdapter {
    fn provider_name(&self) -> &'static str {
        "plaid"
    }

    fn list_accounts<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, AdapterResult<Vec<BankFeedAccount>>> {
        Box::pin(async move {
            let token = require_secret(access_token, "plaid", "access_token")?;
            let resp = self
                .client
                .post(format!("{}/accounts/get", self.base_url))
                .json(&serde_json::json!({
                    "client_id": self.client_id,
                    "secret": self.secret,
                    "access_token": token,
                }))
                .send()
                .await?;
            let parsed: PlaidAccountsApiResponse = ensure_success_json("plaid", resp).await?;
            let mut out = Vec::with_capacity(parsed.accounts.len());
            for acct in parsed.accounts {
                let current_balance = acct
                    .balances
                    .current
                    .as_ref()
                    .filter(|v| !v.is_null())
                    .map(|v| parse_json_decimal(v, "balances.current"))
                    .transpose()?;
                let available_balance = acct
                    .balances
                    .available
                    .as_ref()
                    .filter(|v| !v.is_null())
                    .map(|v| parse_json_decimal(v, "balances.available"))
                    .transpose()?;
                out.push(BankFeedAccount {
                    provider: "plaid".to_string(),
                    account_id: acct.account_id,
                    name: acct.name,
                    mask: acct.mask,
                    kind: map_plaid_account_kind(&acct.account_type),
                    subtype: acct.subtype,
                    currency: acct
                        .balances
                        .iso_currency_code
                        .unwrap_or_else(|| "USD".to_string())
                        .to_ascii_uppercase(),
                    current_balance,
                    available_balance,
                    institution_name: None,
                });
            }
            Ok(out)
        })
    }

    fn sync_transactions<'a>(
        &'a self,
        req: &'a BankSyncRequest,
    ) -> BoxFuture<'a, AdapterResult<BankSyncResponse>> {
        Box::pin(async move {
            let token = require_secret(&req.access_token, "plaid", "access_token")?;
            let mut cursor = req.cursor.clone();
            let mut all_txns = Vec::new();
            let mut removed_ids = Vec::new();
            let mut pages_fetched = 0usize;
            let mut has_more = true;

            while has_more {
                if pages_fetched >= MAX_SYNC_PAGES {
                    return Err(AdapterError::InvalidResponse {
                        provider: "plaid".to_string(),
                        message: format!(
                            "exceeded maximum sync cursor pagination limit ({MAX_SYNC_PAGES})"
                        ),
                    });
                }

                let mut body = serde_json::json!({
                    "client_id": self.client_id,
                    "secret": self.secret,
                    "access_token": token,
                });
                if let Some(ref cur) = cursor {
                    body["cursor"] = Value::String(cur.clone());
                }
                if let Some(cnt) = req.count {
                    body["count"] = Value::Number(cnt.into());
                }

                let mut http_req = self
                    .client
                    .post(format!("{}/transactions/sync", self.base_url))
                    .json(&body);
                if let Some(ref idem) = req.idempotency_key {
                    http_req = http_req.header("Idempotency-Key", format!("{idem}-p{pages_fetched}"));
                }

                let resp = http_req.send().await?;
                let page: PlaidTransactionsSyncApiResponse =
                    ensure_success_json("plaid", resp).await?;
                pages_fetched += 1;

                for raw in page.added.into_iter().chain(page.modified.into_iter()) {
                    if let Some(ref filter_acct) = req.account_id
                        && &raw.account_id != filter_acct
                    {
                        continue;
                    }
                    all_txns.push(normalize_plaid_tx(raw, req.account_kind)?);
                }
                for rem in page.removed {
                    removed_ids.push(rem.transaction_id);
                }

                has_more = page.has_more;
                cursor = Some(page.next_cursor);
            }

            Ok(BankSyncResponse {
                provider: "plaid".to_string(),
                transactions: all_txns,
                removed_ids,
                next_cursor: cursor,
                has_more,
                pages_fetched,
            })
        })
    }
}

/// Verified metadata extracted from a `Plaid-Verification` webhook header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaidWebhookVerification {
    pub issued_at: Option<i64>,
    pub body_sha256: String,
    pub scheme: String,
}

/// Signs a `Plaid-Verification` HS256 JWT header carrying `iat` and `request_body_sha256`.
pub fn sign_plaid_verification_jwt(
    webhook_secret: &str,
    body: &[u8],
    issued_at_unix: i64,
) -> AdapterResult<String> {
    let header = serde_json::json!({ "alg": "HS256", "typ": "JWT" });
    let claims = serde_json::json!({
        "iat": issued_at_unix,
        "request_body_sha256": sha256_hex(body),
    });
    let h_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&header).map_err(|e| AdapterError::Serialization(e.to_string()))?,
    );
    let c_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&claims).map_err(|e| AdapterError::Serialization(e.to_string()))?,
    );
    let signing_input = format!("{h_b64}.{c_b64}");
    let sig_b64 = hmac_sha256_base64url(webhook_secret.as_bytes(), signing_input.as_bytes())?;
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Fail-closed verification of a `Plaid-Verification` webhook header.
///
/// Supports:
/// 1. Signed JWT (`header.payload.signature`, HS256 with `iat` replay window and constant-time
///    `request_body_sha256` match against `SHA-256(body)`).
/// 2. Signed timestamped HMAC (`t=<unix>,v1=<hex_hmac_sha256(secret, "{t}." || body)>`).
pub fn verify_plaid_webhook(
    webhook_secret: &str,
    verification_header: &str,
    body: &[u8],
    now_unix: i64,
    max_age_secs: i64,
) -> AdapterResult<PlaidWebhookVerification> {
    if webhook_secret.trim().is_empty() {
        return Err(AdapterError::SignatureVerification(
            "Plaid webhook secret is not configured".to_string(),
        ));
    }
    let header_trimmed = verification_header.trim();
    if header_trimmed.is_empty() {
        return Err(AdapterError::SignatureVerification(
            "missing Plaid-Verification header".to_string(),
        ));
    }

    let computed_body_sha = sha256_hex(body);

    // Format 1: Compact JWT (`header.payload.signature`)
    let dot_parts: Vec<&str> = header_trimmed.split('.').collect();
    if dot_parts.len() == 3 {
        let signing_input = format!("{}.{}", dot_parts[0], dot_parts[1]);
        let expected_sig =
            hmac_sha256_base64url(webhook_secret.as_bytes(), signing_input.as_bytes())?;
        if !constant_time_eq(expected_sig.as_bytes(), dot_parts[2].as_bytes()) {
            return Err(AdapterError::SignatureVerification(
                "Plaid-Verification JWT signature mismatch".to_string(),
            ));
        }

        let claims_bytes = URL_SAFE_NO_PAD.decode(dot_parts[1]).map_err(|_| {
            AdapterError::SignatureVerification("malformed Plaid-Verification JWT payload".into())
        })?;
        let claims: Value = serde_json::from_slice(&claims_bytes).map_err(|_| {
            AdapterError::SignatureVerification("invalid Plaid-Verification JWT JSON".into())
        })?;

        let iat = claims.get("iat").and_then(Value::as_i64).ok_or_else(|| {
            AdapterError::SignatureVerification("Plaid-Verification JWT missing 'iat'".into())
        })?;
        if (now_unix - iat).abs() > max_age_secs {
            return Err(AdapterError::SignatureVerification(format!(
                "Plaid-Verification timestamp outside {max_age_secs}s replay window"
            )));
        }

        let claimed_sha = claims
            .get("request_body_sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AdapterError::SignatureVerification(
                    "Plaid-Verification JWT missing 'request_body_sha256'".into(),
                )
            })?;
        if !constant_time_eq(
            claimed_sha.to_ascii_lowercase().as_bytes(),
            computed_body_sha.as_bytes(),
        ) {
            return Err(AdapterError::SignatureVerification(
                "Plaid-Verification request_body_sha256 mismatch".into(),
            ));
        }

        return Ok(PlaidWebhookVerification {
            issued_at: Some(iat),
            body_sha256: computed_body_sha,
            scheme: "jwt_hs256".to_string(),
        });
    }

    // Format 2: Timestamped HMAC (`t=<unix>,v1=<hex>`)
    if header_trimmed.contains("v1=") {
        let mut ts: Option<i64> = None;
        let mut sigs: Vec<&str> = Vec::new();
        for part in header_trimmed.split(',') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            match k.trim() {
                "t" => {
                    ts = v.trim().parse::<i64>().ok();
                }
                "v1" => sigs.push(v.trim()),
                _ => {}
            }
        }
        let timestamp = ts.ok_or_else(|| {
            AdapterError::SignatureVerification(
                "Plaid-Verification header missing numeric 't=' timestamp".into(),
            )
        })?;
        if (now_unix - timestamp).abs() > max_age_secs {
            return Err(AdapterError::SignatureVerification(format!(
                "Plaid-Verification timestamp outside {max_age_secs}s replay window"
            )));
        }
        if sigs.is_empty() {
            return Err(AdapterError::SignatureVerification(
                "Plaid-Verification header missing 'v1=' signature".into(),
            ));
        }
        let mut signed_payload = Vec::with_capacity(24 + body.len());
        signed_payload.extend_from_slice(timestamp.to_string().as_bytes());
        signed_payload.push(b'.');
        signed_payload.extend_from_slice(body);
        let matched = sigs.iter().any(|sig| {
            verify_hmac_sha256_hex(webhook_secret.as_bytes(), &signed_payload, sig).is_ok()
        });
        if !matched {
            return Err(AdapterError::SignatureVerification(
                "Plaid-Verification HMAC signature mismatch".into(),
            ));
        }
        return Ok(PlaidWebhookVerification {
            issued_at: Some(timestamp),
            body_sha256: computed_body_sha,
            scheme: "hmac_timestamped".to_string(),
        });
    }

    // Format 3: Bare hex HMAC-SHA256 over raw body
    verify_hmac_sha256_hex(webhook_secret.as_bytes(), body, header_trimmed)?;
    Ok(PlaidWebhookVerification {
        issued_at: None,
        body_sha256: computed_body_sha,
        scheme: "hmac_hex".to_string(),
    })
}

/// Helper to build a timestamped `t=...,v1=...` Plaid-Verification header.
pub fn sign_plaid_verification_hmac(
    webhook_secret: &str,
    timestamp_unix: i64,
    body: &[u8],
) -> AdapterResult<String> {
    let mut signed_payload = Vec::with_capacity(24 + body.len());
    signed_payload.extend_from_slice(timestamp_unix.to_string().as_bytes());
    signed_payload.push(b'.');
    signed_payload.extend_from_slice(body);
    let sig = hmac_sha256_hex(webhook_secret.as_bytes(), &signed_payload)?;
    Ok(format!("t={timestamp_unix},v1={sig}"))
}

// ============================================================================
// Teller Adapter
// ============================================================================

/// Configuration for [`TellerAdapter`].
#[derive(Debug, Clone)]
pub struct TellerConfig {
    pub base_url: String,
    pub timeout_secs: u64,
}

impl TellerConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Teller (`GET /accounts`, `GET /accounts/{id}/transactions`).
#[derive(Debug, Clone)]
pub struct TellerAdapter {
    client: reqwest::Client,
    base_url: String,
}

impl TellerAdapter {
    pub fn new(config: TellerConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "teller")?;
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self { client, base_url })
    }

    /// Normalizes a Teller signed transaction amount into Bomcad's canonical sign convention:
    /// - Teller represents debits/outflows as negative and credits/inflows as positive.
    /// - Depository (`BankChecking`): keeps Teller's sign (`+` deposit, `-` withdrawal).
    /// - Credit Card (`CreditCard`): negates Teller's sign so debit charges become positive
    ///   expenses (`+74.20` Chase Ink diesel) and credit payments become negative (`-333.25`).
    pub fn normalize_amount(raw_amount: Decimal, kind: BankAccountKind) -> Decimal {
        match kind {
            BankAccountKind::Depository => raw_amount,
            BankAccountKind::CreditCard => -raw_amount,
        }
    }

    /// Fetches transactions for a specific Teller account via `GET /accounts/{account_id}/transactions`.
    pub async fn fetch_account_transactions(
        &self,
        access_token: &str,
        account_id: &str,
        account_kind: BankAccountKind,
        from_id: Option<&str>,
        count: Option<u32>,
    ) -> AdapterResult<Vec<CanonicalBankTransaction>> {
        let token = require_secret(access_token, "teller", "access_token")?;
        let acct_id = account_id.trim();
        if acct_id.is_empty() {
            return Err(AdapterError::InvalidInput(
                "Teller account_id must not be empty".to_string(),
            ));
        }

        let mut url = format!("{}/accounts/{acct_id}/transactions", self.base_url);
        let mut qs = Vec::new();
        if let Some(fid) = from_id.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("from_id={fid}"));
        }
        if let Some(c) = count {
            qs.push(format!("count={c}"));
        }
        if !qs.is_empty() {
            url.push('?');
            url.push_str(&qs.join("&"));
        }

        let resp = self
            .client
            .get(url)
            .basic_auth(token, Some(""))
            .send()
            .await?;
        let raw_txns: Vec<TellerTransactionRaw> = ensure_success_json("teller", resp).await?;

        let mut out = Vec::with_capacity(raw_txns.len());
        for raw in raw_txns {
            let date = NaiveDate::parse_from_str(&raw.date, "%Y-%m-%d").map_err(|e| {
                AdapterError::InvalidResponse {
                    provider: "teller".to_string(),
                    message: format!("invalid Teller transaction date '{}': {e}", raw.date),
                }
            })?;
            let parsed_amt = parse_json_decimal(&raw.amount, "amount")?;
            let normalized = Self::normalize_amount(parsed_amt, account_kind);
            let pending = raw.status.eq_ignore_ascii_case("pending");
            let merchant = raw
                .details
                .as_ref()
                .and_then(|d| d.counterparty.as_ref())
                .and_then(|cp| cp.name.clone());

            out.push(CanonicalBankTransaction {
                provider: "teller".to_string(),
                external_id: raw.id,
                account_id: raw.account_id,
                date,
                description: raw.description,
                merchant_name: merchant,
                amount: normalized,
                sign_convention: account_kind.sign_convention(),
                pending,
                replaces_pending_id: None,
                removed: false,
                check_number: None,
                currency: "USD".to_string(),
            });
        }
        Ok(out)
    }
}

#[derive(Debug, Deserialize)]
struct TellerAccountRaw {
    id: String,
    name: String,
    #[serde(default)]
    last_four: Option<String>,
    #[serde(rename = "type")]
    account_type: String,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    institution: Option<TellerInstitutionRaw>,
}

#[derive(Debug, Deserialize)]
struct TellerInstitutionRaw {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TellerTransactionRaw {
    id: String,
    account_id: String,
    date: String,
    description: String,
    amount: Value,
    #[serde(default)]
    status: String,
    #[serde(default)]
    details: Option<TellerTransactionDetailsRaw>,
}

#[derive(Debug, Deserialize)]
struct TellerTransactionDetailsRaw {
    #[serde(default)]
    counterparty: Option<TellerCounterpartyRaw>,
}

#[derive(Debug, Deserialize)]
struct TellerCounterpartyRaw {
    #[serde(default)]
    name: Option<String>,
}

impl BankFeedAdapter for TellerAdapter {
    fn provider_name(&self) -> &'static str {
        "teller"
    }

    fn list_accounts<'a>(
        &'a self,
        access_token: &'a str,
    ) -> BoxFuture<'a, AdapterResult<Vec<BankFeedAccount>>> {
        Box::pin(async move {
            let token = require_secret(access_token, "teller", "access_token")?;
            let resp = self
                .client
                .get(format!("{}/accounts", self.base_url))
                .basic_auth(token, Some(""))
                .send()
                .await?;
            let raw_accts: Vec<TellerAccountRaw> = ensure_success_json("teller", resp).await?;
            let mut out = Vec::with_capacity(raw_accts.len());
            for a in raw_accts {
                let kind = if a.account_type.eq_ignore_ascii_case("credit") {
                    BankAccountKind::CreditCard
                } else {
                    BankAccountKind::Depository
                };
                out.push(BankFeedAccount {
                    provider: "teller".to_string(),
                    account_id: a.id,
                    name: a.name,
                    mask: a.last_four,
                    kind,
                    subtype: a.subtype,
                    currency: a
                        .currency
                        .unwrap_or_else(|| "USD".to_string())
                        .to_ascii_uppercase(),
                    current_balance: None,
                    available_balance: None,
                    institution_name: a.institution.and_then(|i| i.name),
                });
            }
            Ok(out)
        })
    }

    fn sync_transactions<'a>(
        &'a self,
        req: &'a BankSyncRequest,
    ) -> BoxFuture<'a, AdapterResult<BankSyncResponse>> {
        Box::pin(async move {
            let mut all_txns = Vec::new();
            let mut pages_fetched = 0usize;

            if let Some(ref account_id) = req.account_id {
                let txns = self
                    .fetch_account_transactions(
                        &req.access_token,
                        account_id,
                        req.account_kind,
                        req.cursor.as_deref(),
                        req.count,
                    )
                    .await?;
                pages_fetched += 1;
                all_txns.extend(txns);
            } else {
                let accounts = self.list_accounts(&req.access_token).await?;
                for acct in accounts {
                    let txns = self
                        .fetch_account_transactions(
                            &req.access_token,
                            &acct.account_id,
                            acct.kind,
                            req.cursor.as_deref(),
                            req.count,
                        )
                        .await?;
                    pages_fetched += 1;
                    all_txns.extend(txns);
                }
            }

            let next_cursor = all_txns.last().map(|t| t.external_id.clone());
            Ok(BankSyncResponse {
                provider: "teller".to_string(),
                transactions: all_txns,
                removed_ids: Vec::new(),
                next_cursor,
                has_more: false,
                pages_fetched,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, header_exists, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn dec(s: &str) -> Decimal {
        s.parse().expect("valid decimal")
    }

    #[tokio::test]
    async fn plaid_link_token_and_paginated_sync_respects_cc_vs_depository_signs() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/link/token/create"))
            .and(body_partial_json(json!({
                "client_id": "plaid_cid",
                "secret": "plaid_sec",
                "user": { "client_user_id": "usr-42" }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "link_token": "link-live-abc123",
                "expiration": "2026-12-31T23:59:59Z",
                "request_id": "req-link-01"
            })))
            .mount(&server)
            .await;

        // Page 1 of /transactions/sync (initial cursor omitted, returns has_more: true)
        Mock::given(method("POST"))
            .and(path("/transactions/sync"))
            .and(body_partial_json(json!({ "access_token": "access-cc-1" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "added": [
                    {
                        "transaction_id": "plaid-tx-diesel",
                        "account_id": "acct-chase-ink",
                        "date": "2026-06-15",
                        "amount": 74.20,
                        "name": "CASEYS DIESEL #104",
                        "merchant_name": "Casey's",
                        "pending": false,
                        "pending_transaction_id": "plaid-tx-diesel-pend",
                        "iso_currency_code": "USD"
                    }
                ],
                "modified": [],
                "removed": [],
                "next_cursor": "cursor-page-2",
                "has_more": true
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        // Page 2 of /transactions/sync (passes cursor-page-2, returns has_more: false)
        Mock::given(method("POST"))
            .and(path("/transactions/sync"))
            .and(body_partial_json(json!({
                "access_token": "access-cc-1",
                "cursor": "cursor-page-2"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "added": [
                    {
                        "transaction_id": "plaid-tx-autopay",
                        "account_id": "acct-chase-ink",
                        "date": "2026-06-20",
                        "amount": -333.25,
                        "name": "AUTOPAY PAYMENT THANK YOU",
                        "pending": false,
                        "iso_currency_code": "USD"
                    }
                ],
                "modified": [],
                "removed": [
                    { "transaction_id": "plaid-tx-dropped-pend" }
                ],
                "next_cursor": "cursor-final",
                "has_more": false
            })))
            .mount(&server)
            .await;

        // Depository checking sync
        Mock::given(method("POST"))
            .and(path("/transactions/sync"))
            .and(body_partial_json(json!({ "access_token": "access-chk-1" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "added": [
                    {
                        "transaction_id": "plaid-chk-dep",
                        "account_id": "acct-checking",
                        "date": "2026-06-10",
                        "amount": -630.00,
                        "name": "STRIPE PAYOUT",
                        "pending": false,
                        "iso_currency_code": "USD"
                    },
                    {
                        "transaction_id": "plaid-chk-wd",
                        "account_id": "acct-checking",
                        "date": "2026-06-11",
                        "amount": 125.00,
                        "name": "CHECK #1042",
                        "pending": false,
                        "check_number": "1042",
                        "iso_currency_code": "USD"
                    }
                ],
                "modified": [],
                "removed": [],
                "next_cursor": "cursor-chk-1",
                "has_more": false
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/accounts/get"))
            .and(body_partial_json(json!({ "access_token": "access-cc-1" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "accounts": [
                    {
                        "account_id": "acct-chase-ink",
                        "name": "Chase Ink Business Unlimited",
                        "mask": "8899",
                        "type": "credit",
                        "subtype": "credit card",
                        "balances": {
                            "current": 74.20,
                            "available": 9925.80,
                            "iso_currency_code": "USD"
                        }
                    }
                ]
            })))
            .mount(&server)
            .await;

        let adapter = PlaidAdapter::new(PlaidConfig::new(server.uri(), "plaid_cid", "plaid_sec"))
            .expect("valid plaid config");

        let accts = adapter
            .list_accounts("access-cc-1")
            .await
            .expect("plaid accounts");
        assert_eq!(accts.len(), 1);
        assert_eq!(accts[0].kind, BankAccountKind::CreditCard);
        assert_eq!(accts[0].current_balance, Some(dec("74.20")));

        let link = adapter
            .create_link_token(&LinkTokenRequest {
                client_name: "Voss Farms LLC".to_string(),
                user_id: "usr-42".to_string(),
                products: vec!["transactions".to_string()],
                country_codes: vec!["US".to_string()],
                language: "en".to_string(),
                webhook_url: Some("https://erp.voss.example/api/v2/webhooks/plaid".to_string()),
            })
            .await
            .expect("link token created");
        assert_eq!(link.link_token, "link-live-abc123");

        // Credit card sync: Chase Ink diesel purchase MUST stay +74.20 (positive expense on CC!)
        let cc_sync = adapter
            .sync_transactions(&BankSyncRequest {
                access_token: "access-cc-1".to_string(),
                account_id: Some("acct-chase-ink".to_string()),
                account_kind: BankAccountKind::CreditCard,
                cursor: None,
                count: Some(50),
                idempotency_key: Some("sync-cc-001".to_string()),
            })
            .await
            .expect("cc sync");
        assert_eq!(cc_sync.pages_fetched, 2);
        assert_eq!(cc_sync.next_cursor.as_deref(), Some("cursor-final"));
        assert!(!cc_sync.has_more);
        assert_eq!(cc_sync.transactions.len(), 2);
        assert_eq!(cc_sync.transactions[0].amount, dec("74.20"));
        assert_eq!(
            cc_sync.transactions[0].sign_convention,
            StatementSignConvention::CreditCard
        );
        assert_eq!(
            cc_sync.transactions[0].replaces_pending_id.as_deref(),
            Some("plaid-tx-diesel-pend")
        );
        assert_eq!(cc_sync.transactions[1].amount, dec("-333.25"));
        assert_eq!(cc_sync.removed_ids, vec!["plaid-tx-dropped-pend"]);
        let raw_line = cc_sync.transactions[0].to_raw_statement_line();
        assert_eq!(raw_line.amount, dec("74.20"));

        // Depository sync: deposit becomes +630.00, check withdrawal becomes -125.00
        let chk_sync = adapter
            .sync_transactions(&BankSyncRequest {
                access_token: "access-chk-1".to_string(),
                account_id: Some("acct-checking".to_string()),
                account_kind: BankAccountKind::Depository,
                cursor: None,
                count: None,
                idempotency_key: None,
            })
            .await
            .expect("checking sync");
        assert_eq!(chk_sync.transactions[0].amount, dec("630.00"));
        assert_eq!(chk_sync.transactions[1].amount, dec("-125.00"));
        assert_eq!(chk_sync.transactions[1].check_number.as_deref(), Some("1042"));
    }

    #[test]
    fn plaid_webhook_verification_accepts_valid_and_rejects_tampered_or_stale() {
        let secret = "whsec_plaid_test_secret_123";
        let body = br#"{"webhook_type":"TRANSACTIONS","webhook_code":"SYNC_UPDATES_AVAILABLE"}"#;
        let now = 1_750_000_000i64;

        // 1. Valid JWT HS256
        let jwt = sign_plaid_verification_jwt(secret, body, now - 10).expect("sign jwt");
        let verified = verify_plaid_webhook(secret, &jwt, body, now, 300).expect("valid jwt");
        assert_eq!(verified.scheme, "jwt_hs256");

        // 2. Tampered body rejected
        assert!(verify_plaid_webhook(secret, &jwt, b"{}", now, 300).is_err());
        // 3. Expired replay window rejected
        assert!(verify_plaid_webhook(secret, &jwt, body, now + 600, 300).is_err());
        // 4. Wrong secret rejected
        assert!(verify_plaid_webhook("wrong-secret", &jwt, body, now, 300).is_err());
        // 5. Timestamped HMAC format
        let hmac_hdr = sign_plaid_verification_hmac(secret, now - 5, body).expect("sign hmac");
        let verified_hmac =
            verify_plaid_webhook(secret, &hmac_hdr, body, now, 300).expect("valid hmac");
        assert_eq!(verified_hmac.scheme, "hmac_timestamped");
    }

    #[tokio::test]
    async fn teller_accounts_and_transactions_normalize_cc_and_depository_signs() {
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/accounts"))
            .and(header_exists("authorization"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "id": "acc_teller_chk",
                    "name": "Operating Checking",
                    "last_four": "4410",
                    "type": "depository",
                    "subtype": "checking",
                    "currency": "USD",
                    "institution": { "name": "Mercury" }
                },
                {
                    "id": "acc_teller_cc",
                    "name": "Chase Ink Business Unlimited",
                    "last_four": "8899",
                    "type": "credit",
                    "subtype": "credit_card",
                    "currency": "USD",
                    "institution": { "name": "Chase" }
                }
            ])))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/accounts/acc_teller_cc/transactions"))
            .and(query_param("count", "25"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "id": "txn_cc_diesel",
                    "account_id": "acc_teller_cc",
                    "date": "2026-06-15",
                    "description": "CHASE INK DIESEL #44",
                    "amount": "-74.20",
                    "status": "posted",
                    "details": { "counterparty": { "name": "Casey's General Store" } }
                },
                {
                    "id": "txn_cc_pmt",
                    "account_id": "acc_teller_cc",
                    "date": "2026-06-20",
                    "description": "PAYMENT THANK YOU",
                    "amount": "333.25",
                    "status": "posted"
                }
            ])))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/accounts/acc_teller_chk/transactions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "id": "txn_chk_in",
                    "account_id": "acc_teller_chk",
                    "date": "2026-06-12",
                    "description": "CUSTOMER ACH DEPOSIT",
                    "amount": "1250.00",
                    "status": "posted"
                },
                {
                    "id": "txn_chk_out",
                    "account_id": "acc_teller_chk",
                    "date": "2026-06-13",
                    "description": "UTILITY AUTOPAY",
                    "amount": "-88.50",
                    "status": "pending"
                }
            ])))
            .mount(&server)
            .await;

        let adapter = TellerAdapter::new(TellerConfig::new(server.uri())).expect("valid teller");
        let accounts = adapter
            .list_accounts("test_teller_token")
            .await
            .expect("list teller accounts");
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].kind, BankAccountKind::Depository);
        assert_eq!(accounts[1].kind, BankAccountKind::CreditCard);

        // Credit card: Chase Ink diesel debit (-74.20 raw) -> +74.20 positive expense on CC!
        let cc_sync = adapter
            .sync_transactions(&BankSyncRequest {
                access_token: "test_teller_token".to_string(),
                account_id: Some("acc_teller_cc".to_string()),
                account_kind: BankAccountKind::CreditCard,
                cursor: None,
                count: Some(25),
                idempotency_key: None,
            })
            .await
            .expect("teller cc sync");
        assert_eq!(cc_sync.transactions.len(), 2);
        assert_eq!(cc_sync.transactions[0].amount, dec("74.20"));
        assert_eq!(cc_sync.transactions[1].amount, dec("-333.25"));

        // Depository: deposit +1250.00, utility withdrawal -88.50 (pending)
        let chk_txns = adapter
            .fetch_account_transactions(
                "test_teller_token",
                "acc_teller_chk",
                BankAccountKind::Depository,
                None,
                None,
            )
            .await
            .expect("teller chk txns");
        assert_eq!(chk_txns[0].amount, dec("1250.00"));
        assert_eq!(chk_txns[1].amount, dec("-88.50"));
        assert!(chk_txns[1].pending);
    }

    #[tokio::test]
    async fn bank_adapters_fail_closed_on_upstream_http_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/transactions/sync"))
            .respond_with(ResponseTemplate::new(502).set_body_string("upstream gateway error"))
            .mount(&server)
            .await;

        let adapter = PlaidAdapter::new(PlaidConfig::new(server.uri(), "cid", "sec"))
            .expect("valid plaid");
        let err = adapter
            .sync_transactions(&BankSyncRequest {
                access_token: "tok".to_string(),
                account_id: None,
                account_kind: BankAccountKind::Depository,
                cursor: None,
                count: None,
                idempotency_key: None,
            })
            .await
            .expect_err("must fail closed on 502");
        assert!(matches!(
            err,
            AdapterError::UpstreamStatus { status: 502, .. }
        ));
    }
}
