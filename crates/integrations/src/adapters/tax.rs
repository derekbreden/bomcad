//! Live async HTTP external sales tax adapters (**Avalara AvaTax**, **TaxJar**, **Stripe Tax**)
//! and a deterministic 50-state + DC **Economic Nexus Tracker**.
//!
//! Hard invariants:
//! - In `TaxExecutionMode::Live`, HTTP/network/4xx/5xx failures ALWAYS return `Err(...)` and
//!   are NEVER silently swallowed or downgraded to local rates.
//! - Local bounded US sales tax calculation (`bomcad_compliance::UsSalesTaxPack` /
//!   `bomcad_books::calculate_bounded_us_tax_v2`) runs ONLY when explicitly configured in
//!   `TaxExecutionMode::ExplicitOfflineLocal`.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_books::{BooksWorkspace, BoundedUsTaxV2Request, calculate_bounded_us_tax_v2};
use bomcad_compliance::us_tax::TaxableCategory;
use bomcad_compliance::{
    ExemptionCertificate, ExemptionKind, NexusConfig, NexusType, StateNexus, UsRateTable,
    UsSalesTaxPack,
};
use bomcad_erp_core::{
    CompanyCode, CompliancePack, Currency, InvoiceKind, PartId, PartyTaxInfo, TaxInvoice,
    TaxInvoiceLine, Unit,
};
use chrono::{Datelike, Duration, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::{
    AdapterError, AdapterResult, BoxFuture, DEFAULT_HTTP_TIMEOUT_SECS, build_http_client,
    cents_to_decimal, decimal_to_cents, ensure_success_json, form_urlencode, normalize_base_url,
    parse_json_decimal, require_secret,
};

/// Official Avalara AvaTax production base URL.
pub const AVALARA_PRODUCTION_BASE_URL: &str = "https://rest.avatax.com";
/// Official TaxJar production base URL.
pub const TAXJAR_PRODUCTION_BASE_URL: &str = "https://api.taxjar.com";
/// Official Stripe Tax production base URL.
pub const STRIPE_TAX_PRODUCTION_BASE_URL: &str = "https://api.stripe.com";

/// Execution mode for external tax adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxExecutionMode {
    /// Live HTTP call to the configured tax provider; fails closed on any HTTP error.
    #[default]
    Live,
    /// Explicitly configured offline mode using deterministic bounded US sales tax calculation.
    ExplicitOfflineLocal,
}

/// Postal address used for origin (`ship_from`) and destination (`ship_to`) tax calculation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxAddress {
    #[serde(default)]
    pub street: String,
    pub city: String,
    pub state: String,
    pub postal_code: String,
    #[serde(default = "default_us")]
    pub country: String,
}

fn default_us() -> String {
    "US".to_string()
}

/// Single taxable invoice/quote line sent to an external tax engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTaxLine {
    pub line_id: String,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_category: Option<TaxableCategory>,
}

/// Canonical request payload for external sales tax calculation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalTaxRequest {
    pub transaction_code: String,
    pub date: NaiveDate,
    pub company_code: String,
    pub customer_code: String,
    pub ship_from: TaxAddress,
    pub ship_to: TaxAddress,
    pub lines: Vec<ExternalTaxLine>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub shipping_amount: Decimal,
    #[serde(default = "default_usd")]
    pub currency: String,
    #[serde(default)]
    pub commit: bool,
    #[serde(default)]
    pub nexus_states: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

fn default_usd() -> String {
    "USD".to_string()
}

impl ExternalTaxRequest {
    pub fn subtotal(&self) -> Decimal {
        self.lines
            .iter()
            .fold(Decimal::ZERO, |acc, line| acc + line.amount)
    }
}

/// Single jurisdiction-level tax breakdown line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTaxJurisdictionLine {
    pub jurisdiction: String,
    pub tax_name: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub taxable_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
}

/// Canonical sales tax calculation quote returned by an external tax adapter or explicit offline mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTaxQuote {
    pub provider: String,
    pub transaction_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub effective_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    pub live_provider_called: bool,
    pub committed: bool,
    pub jurisdictions: Vec<ExternalTaxJurisdictionLine>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Async trait implemented by external sales tax calculation providers.
pub trait ExternalTaxAdapter: Send + Sync {
    fn provider_name(&self) -> &'static str;

    fn execution_mode(&self) -> TaxExecutionMode;

    fn calculate_tax<'a>(
        &'a self,
        req: &'a ExternalTaxRequest,
    ) -> BoxFuture<'a, AdapterResult<ExternalTaxQuote>>;
}

/// Deterministic offline US sales tax calculation powered by `bomcad_compliance::UsSalesTaxPack`
/// (matching `bomcad_books::calculate_bounded_us_tax_v2`). Invoked ONLY in explicit offline mode.
pub fn calculate_explicit_offline_us_tax(
    provider_label: &str,
    req: &ExternalTaxRequest,
) -> AdapterResult<ExternalTaxQuote> {
    if req.lines.is_empty() {
        return Err(AdapterError::InvalidInput(
            "tax calculation requires at least one line item".to_string(),
        ));
    }

    let mut nexus = NexusConfig::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for st in &req.nexus_states {
        let code = st.trim().to_ascii_uppercase();
        if code.len() == 2 && seen.insert(code.clone()) {
            nexus.add_nexus(StateNexus {
                state: code.clone(),
                nexus_type: NexusType::Physical,
                registration_id: format!("OFFLINE-{code}"),
                effective_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
                effective_until: None,
            })?;
        }
    }
    if seen.is_empty() && !req.ship_from.state.trim().is_empty() {
        let origin_state = req.ship_from.state.trim().to_ascii_uppercase();
        nexus.add_nexus(StateNexus {
            state: origin_state.clone(),
            nexus_type: NexusType::Physical,
            registration_id: format!("OFFLINE-{origin_state}"),
            effective_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            effective_until: None,
        })?;
    }

    let rates = UsRateTable::with_default_hubs();
    let mut pack = UsSalesTaxPack::new(nexus, rates);
    if let Some(ref cert_id) = req.exemption_certificate_id
        && !cert_id.trim().is_empty()
    {
        pack.register_exemption(ExemptionCertificate {
            certificate_id: cert_id.trim().to_string(),
            buyer_tax_id: req.customer_code.clone(),
            kind: ExemptionKind::Resale,
            states: vec![req.ship_to.state.trim().to_ascii_uppercase()],
            valid_from: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            valid_until: NaiveDate::from_ymd_opt(2035, 12, 31).unwrap(),
            description: "Explicit offline exemption certificate".to_string(),
        })?;
    }

    let mut invoice_lines = Vec::with_capacity(req.lines.len() + 1);
    let mut subtotal = Decimal::ZERO;
    for (idx, line) in req.lines.iter().enumerate() {
        subtotal += line.amount;
        let cat = line.item_category.unwrap_or(TaxableCategory::TangibleGoods);
        invoice_lines.push(TaxInvoiceLine {
            line_no: (idx + 1) as u32,
            part_id: PartId::new(&line.line_id),
            description: line.description.clone(),
            quantity: line.quantity,
            unit: Unit::Ea,
            unit_price: line.amount,
            line_total: line.amount,
            commodity_code: None,
            tax_category: cat.as_invoice_tax_category().to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        });
    }
    if req.shipping_amount > Decimal::ZERO {
        subtotal += req.shipping_amount;
        invoice_lines.push(TaxInvoiceLine {
            line_no: (invoice_lines.len() + 1) as u32,
            part_id: PartId::new("SHIPPING"),
            description: "Shipping".to_string(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            unit_price: req.shipping_amount,
            line_total: req.shipping_amount,
            commodity_code: None,
            tax_category: TaxableCategory::Shipping
                .as_invoice_tax_category()
                .to_string(),
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        });
    }

    let issue_dt = Utc
        .from_utc_datetime(&req.date.and_hms_opt(0, 0, 0).unwrap());

    let mut tax_inv = TaxInvoice {
        invoice_id: req.transaction_code.clone(),
        company: CompanyCode::new(&req.company_code),
        series: "OFF".to_string(),
        folio: "1".to_string(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: req.date,
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: PartyTaxInfo {
            legal_name: req.company_code.clone(),
            tax_id: String::new(),
            country_iso2: req.ship_from.country.clone(),
            postal_code: req.ship_from.postal_code.clone(),
            state: req.ship_from.state.clone(),
            city: req.ship_from.city.clone(),
            street: req.ship_from.street.clone(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        buyer: PartyTaxInfo {
            legal_name: req.customer_code.clone(),
            tax_id: req.customer_code.clone(),
            country_iso2: req.ship_to.country.clone(),
            postal_code: req.ship_to.postal_code.clone(),
            state: req.ship_to.state.clone(),
            city: req.ship_to.city.clone(),
            street: req.ship_to.street.clone(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: req.exemption_certificate_id.clone(),
        },
        payment_terms: "Net 30".to_string(),
        payment_method: "AR".to_string(),
        payment_form: "transfer".to_string(),
        buyer_reference: None,
        export_code: None,
        lines: invoice_lines,
        subtotal,
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: subtotal,
        reference_po: None,
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let result = pack.calculate_tax(&mut tax_inv)?;
    let effective_rate = if subtotal > Decimal::ZERO {
        (result.total_tax / subtotal).round_dp(6)
    } else {
        Decimal::ZERO
    };
    let jurisdictions = result
        .breakdown
        .into_iter()
        .map(|b| ExternalTaxJurisdictionLine {
            jurisdiction: b.jurisdiction,
            tax_name: b.tax_type,
            rate: b.rate,
            taxable_amount: b.taxable_base,
            tax_amount: b.amount,
        })
        .collect();
    let mut warnings = vec![format!(
        "Calculated deterministically in explicit offline mode via bomcad-compliance (no live {provider_label} HTTP call)."
    )];
    if let Some(reason) = result.exempt_reason {
        warnings.push(reason);
    }

    Ok(ExternalTaxQuote {
        provider: format!("{provider_label}:offline_bounded_us_tax_v2"),
        transaction_id: format!("offline-{}", req.transaction_code),
        subtotal,
        total_tax: result.total_tax,
        effective_rate,
        grand_total: subtotal + result.total_tax,
        live_provider_called: false,
        committed: false,
        jurisdictions,
        warnings,
    })
}

/// Explicit offline fallback backed directly by a tenant's [`BooksWorkspace`] via
/// [`bomcad_books::calculate_bounded_us_tax_v2`].
pub fn calculate_explicit_offline_with_workspace(
    ws: &BooksWorkspace,
    req: &ExternalTaxRequest,
) -> AdapterResult<ExternalTaxQuote> {
    let subtotal = req.subtotal() + req.shipping_amount;
    let first_category = req.lines.first().and_then(|l| l.item_category);
    let bounded = calculate_bounded_us_tax_v2(
        ws,
        BoundedUsTaxV2Request {
            date: req.date,
            ship_to_state: req.ship_to.state.clone(),
            ship_to_city: req.ship_to.city.clone(),
            ship_to_postal_code: req.ship_to.postal_code.clone(),
            ship_to_country: req.ship_to.country.clone(),
            subtotal,
            is_credit_note: false,
            nexus_states: req.nexus_states.clone(),
            exemption_certificate_id: req.exemption_certificate_id.clone(),
            buyer_tax_id: Some(req.customer_code.clone()),
            custom_rate_table_csv: None,
            item_category: first_category,
        },
    )?;

    let effective_rate = if bounded.subtotal > Decimal::ZERO {
        (bounded.tax_total / bounded.subtotal).round_dp(6)
    } else {
        Decimal::ZERO
    };
    let jurisdictions = bounded
        .breakdown
        .into_iter()
        .map(|b| ExternalTaxJurisdictionLine {
            jurisdiction: b.jurisdiction,
            tax_name: b.tax_type,
            rate: b.rate,
            taxable_amount: b.taxable_base,
            tax_amount: b.amount,
        })
        .collect();
    let mut warnings = vec![bounded.rate_source];
    if let Some(reason) = bounded.exempt_or_unsupported_reason {
        warnings.push(reason);
    }

    Ok(ExternalTaxQuote {
        provider: "offline_bounded_us_tax_v2".to_string(),
        transaction_id: format!("offline-ws-{}", req.transaction_code),
        subtotal: bounded.subtotal,
        total_tax: bounded.tax_total,
        effective_rate,
        grand_total: bounded.grand_total,
        live_provider_called: false,
        committed: false,
        jurisdictions,
        warnings,
    })
}

// ============================================================================
// Avalara AvaTax Adapter (`POST /api/v2/transactions/create`)
// ============================================================================

/// Configuration for [`AvalaraAdapter`].
#[derive(Debug, Clone)]
pub struct AvalaraConfig {
    pub base_url: String,
    pub account_id: String,
    pub license_key: String,
    pub company_code: String,
    pub mode: TaxExecutionMode,
    pub timeout_secs: u64,
}

impl AvalaraConfig {
    pub fn live(
        base_url: impl Into<String>,
        account_id: impl Into<String>,
        license_key: impl Into<String>,
        company_code: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            account_id: account_id.into(),
            license_key: license_key.into(),
            company_code: company_code.into(),
            mode: TaxExecutionMode::Live,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }

    pub fn explicit_offline(company_code: impl Into<String>) -> Self {
        Self {
            base_url: AVALARA_PRODUCTION_BASE_URL.to_string(),
            account_id: String::new(),
            license_key: String::new(),
            company_code: company_code.into(),
            mode: TaxExecutionMode::ExplicitOfflineLocal,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Avalara AvaTax (`POST /api/v2/transactions/create`).
#[derive(Debug, Clone)]
pub struct AvalaraAdapter {
    client: reqwest::Client,
    base_url: String,
    account_id: String,
    license_key: String,
    company_code: String,
    mode: TaxExecutionMode,
}

impl AvalaraAdapter {
    pub fn new(config: AvalaraConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "avalara")?;
        let (account_id, license_key) = if config.mode == TaxExecutionMode::Live {
            (
                require_secret(&config.account_id, "avalara", "account_id")?.to_string(),
                require_secret(&config.license_key, "avalara", "license_key")?.to_string(),
            )
        } else {
            (config.account_id, config.license_key)
        };
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            account_id,
            license_key,
            company_code: config.company_code,
            mode: config.mode,
        })
    }
}

#[derive(Debug, Deserialize)]
struct AvalaraTxnApiResponse {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    code: Option<String>,
    #[serde(rename = "totalAmount")]
    total_amount: Value,
    #[serde(rename = "totalTax")]
    total_tax: Value,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    summary: Vec<AvalaraSummaryLineRaw>,
}

#[derive(Debug, Deserialize)]
struct AvalaraSummaryLineRaw {
    #[serde(rename = "jurisName", default)]
    juris_name: String,
    #[serde(rename = "taxName", default)]
    tax_name: String,
    rate: Value,
    taxable: Value,
    tax: Value,
}

impl ExternalTaxAdapter for AvalaraAdapter {
    fn provider_name(&self) -> &'static str {
        "avalara"
    }

    fn execution_mode(&self) -> TaxExecutionMode {
        self.mode
    }

    fn calculate_tax<'a>(
        &'a self,
        req: &'a ExternalTaxRequest,
    ) -> BoxFuture<'a, AdapterResult<ExternalTaxQuote>> {
        Box::pin(async move {
            if self.mode == TaxExecutionMode::ExplicitOfflineLocal {
                return calculate_explicit_offline_us_tax("avalara", req);
            }
            if req.lines.is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Avalara transaction requires at least one line".to_string(),
                ));
            }

            let mut lines_json: Vec<Value> = req
                .lines
                .iter()
                .map(|l| {
                    let mut obj = serde_json::json!({
                        "number": l.line_id,
                        "quantity": l.quantity.to_string(),
                        "amount": l.amount.to_string(),
                        "description": l.description,
                    });
                    if let Some(ref tc) = l.tax_code {
                        obj["taxCode"] = Value::String(tc.clone());
                    }
                    obj
                })
                .collect();

            if req.shipping_amount > Decimal::ZERO {
                lines_json.push(serde_json::json!({
                    "number": "SHIPPING",
                    "quantity": "1",
                    "amount": req.shipping_amount.to_string(),
                    "taxCode": "FR020100",
                    "description": "Freight / Shipping",
                }));
            }

            let doc_type = if req.commit {
                "SalesInvoice"
            } else {
                "SalesOrder"
            };
            let company_code = if req.company_code.trim().is_empty() {
                self.company_code.clone()
            } else {
                req.company_code.clone()
            };

            let body = serde_json::json!({
                "type": doc_type,
                "companyCode": company_code,
                "code": req.transaction_code,
                "date": req.date.format("%Y-%m-%d").to_string(),
                "customerCode": req.customer_code,
                "currencyCode": req.currency,
                "commit": req.commit,
                "addresses": {
                    "shipFrom": {
                        "line1": req.ship_from.street,
                        "city": req.ship_from.city,
                        "region": req.ship_from.state,
                        "country": req.ship_from.country,
                        "postalCode": req.ship_from.postal_code,
                    },
                    "shipTo": {
                        "line1": req.ship_to.street,
                        "city": req.ship_to.city,
                        "region": req.ship_to.state,
                        "country": req.ship_to.country,
                        "postalCode": req.ship_to.postal_code,
                    }
                },
                "lines": lines_json,
            });

            let mut http_req = self
                .client
                .post(format!("{}/api/v2/transactions/create", self.base_url))
                .basic_auth(&self.account_id, Some(&self.license_key))
                .header("X-Avalara-Client", "bomcad;0.1;rust;1.0")
                .json(&body);
            if let Some(ref idem) = req.idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }

            let resp = http_req.send().await?;
            let raw: AvalaraTxnApiResponse = ensure_success_json("avalara", resp).await?;
            let subtotal = parse_json_decimal(&raw.total_amount, "totalAmount")?;
            let total_tax = parse_json_decimal(&raw.total_tax, "totalTax")?;
            let effective_rate = if subtotal > Decimal::ZERO {
                (total_tax / subtotal).round_dp(6)
            } else {
                Decimal::ZERO
            };
            let mut jurisdictions = Vec::with_capacity(raw.summary.len());
            for s in raw.summary {
                jurisdictions.push(ExternalTaxJurisdictionLine {
                    jurisdiction: s.juris_name,
                    tax_name: s.tax_name,
                    rate: parse_json_decimal(&s.rate, "summary.rate")?,
                    taxable_amount: parse_json_decimal(&s.taxable, "summary.taxable")?,
                    tax_amount: parse_json_decimal(&s.tax, "summary.tax")?,
                });
            }
            let txn_id = raw
                .code
                .or_else(|| raw.id.map(|v| v.to_string()))
                .unwrap_or_else(|| req.transaction_code.clone());
            let committed = raw
                .status
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("Committed"))
                || req.commit;

            Ok(ExternalTaxQuote {
                provider: "avalara".to_string(),
                transaction_id: txn_id,
                subtotal,
                total_tax,
                effective_rate,
                grand_total: subtotal + total_tax,
                live_provider_called: true,
                committed,
                jurisdictions,
                warnings: Vec::new(),
            })
        })
    }
}

// ============================================================================
// TaxJar Adapter (`POST /v2/taxes`)
// ============================================================================

/// Configuration for [`TaxJarAdapter`].
#[derive(Debug, Clone)]
pub struct TaxJarConfig {
    pub base_url: String,
    pub api_token: String,
    pub mode: TaxExecutionMode,
    pub timeout_secs: u64,
}

impl TaxJarConfig {
    pub fn live(base_url: impl Into<String>, api_token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_token: api_token.into(),
            mode: TaxExecutionMode::Live,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }

    pub fn explicit_offline() -> Self {
        Self {
            base_url: TAXJAR_PRODUCTION_BASE_URL.to_string(),
            api_token: String::new(),
            mode: TaxExecutionMode::ExplicitOfflineLocal,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for TaxJar (`POST /v2/taxes`).
#[derive(Debug, Clone)]
pub struct TaxJarAdapter {
    client: reqwest::Client,
    base_url: String,
    api_token: String,
    mode: TaxExecutionMode,
}

impl TaxJarAdapter {
    pub fn new(config: TaxJarConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "taxjar")?;
        let api_token = if config.mode == TaxExecutionMode::Live {
            require_secret(&config.api_token, "taxjar", "api_token")?.to_string()
        } else {
            config.api_token
        };
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            api_token,
            mode: config.mode,
        })
    }
}

#[derive(Debug, Deserialize)]
struct TaxJarApiResponse {
    tax: TaxJarTaxBodyRaw,
}

#[derive(Debug, Deserialize)]
struct TaxJarTaxBodyRaw {
    amount_to_collect: Value,
    rate: Value,
    #[serde(default)]
    taxable_amount: Option<Value>,
    #[serde(default)]
    breakdown: Option<TaxJarBreakdownRaw>,
}

#[derive(Debug, Deserialize)]
struct TaxJarBreakdownRaw {
    #[serde(default)]
    state_tax_rate: Option<Value>,
    #[serde(default)]
    state_tax_collectable: Option<Value>,
    #[serde(default)]
    county_tax_rate: Option<Value>,
    #[serde(default)]
    county_tax_collectable: Option<Value>,
    #[serde(default)]
    city_tax_rate: Option<Value>,
    #[serde(default)]
    city_tax_collectable: Option<Value>,
}

impl ExternalTaxAdapter for TaxJarAdapter {
    fn provider_name(&self) -> &'static str {
        "taxjar"
    }

    fn execution_mode(&self) -> TaxExecutionMode {
        self.mode
    }

    fn calculate_tax<'a>(
        &'a self,
        req: &'a ExternalTaxRequest,
    ) -> BoxFuture<'a, AdapterResult<ExternalTaxQuote>> {
        Box::pin(async move {
            if self.mode == TaxExecutionMode::ExplicitOfflineLocal {
                return calculate_explicit_offline_us_tax("taxjar", req);
            }
            if req.lines.is_empty() {
                return Err(AdapterError::InvalidInput(
                    "TaxJar request requires at least one line".to_string(),
                ));
            }
            let subtotal = req.subtotal();
            let line_items: Vec<Value> = req
                .lines
                .iter()
                .map(|l| {
                    let mut item = serde_json::json!({
                        "id": l.line_id,
                        "quantity": l.quantity.to_string(),
                        "unit_price": l.amount.to_string(),
                    });
                    if let Some(ref tc) = l.tax_code {
                        item["product_tax_code"] = Value::String(tc.clone());
                    }
                    item
                })
                .collect();

            let body = serde_json::json!({
                "from_country": req.ship_from.country,
                "from_zip": req.ship_from.postal_code,
                "from_state": req.ship_from.state,
                "from_city": req.ship_from.city,
                "from_street": req.ship_from.street,
                "to_country": req.ship_to.country,
                "to_zip": req.ship_to.postal_code,
                "to_state": req.ship_to.state,
                "to_city": req.ship_to.city,
                "to_street": req.ship_to.street,
                "amount": subtotal.to_string(),
                "shipping": req.shipping_amount.to_string(),
                "line_items": line_items,
            });

            let resp = self
                .client
                .post(format!("{}/v2/taxes", self.base_url))
                .bearer_auth(&self.api_token)
                .json(&body)
                .send()
                .await?;

            let parsed: TaxJarApiResponse = ensure_success_json("taxjar", resp).await?;
            let total_tax = parse_json_decimal(&parsed.tax.amount_to_collect, "amount_to_collect")?;
            let effective_rate = parse_json_decimal(&parsed.tax.rate, "rate")?;
            let taxable = parsed
                .tax
                .taxable_amount
                .as_ref()
                .map(|v| parse_json_decimal(v, "taxable_amount"))
                .transpose()?
                .unwrap_or(subtotal);

            let mut jurisdictions = Vec::new();
            if let Some(bd) = parsed.tax.breakdown {
                if let (Some(r), Some(a)) = (bd.state_tax_rate, bd.state_tax_collectable) {
                    let amt = parse_json_decimal(&a, "state_tax_collectable")?;
                    if !amt.is_zero() {
                        jurisdictions.push(ExternalTaxJurisdictionLine {
                            jurisdiction: req.ship_to.state.clone(),
                            tax_name: "State Sales Tax".to_string(),
                            rate: parse_json_decimal(&r, "state_tax_rate")?,
                            taxable_amount: taxable,
                            tax_amount: amt,
                        });
                    }
                }
                if let (Some(r), Some(a)) = (bd.county_tax_rate, bd.county_tax_collectable) {
                    let amt = parse_json_decimal(&a, "county_tax_collectable")?;
                    if !amt.is_zero() {
                        jurisdictions.push(ExternalTaxJurisdictionLine {
                            jurisdiction: format!("{}-COUNTY", req.ship_to.state),
                            tax_name: "County Sales Tax".to_string(),
                            rate: parse_json_decimal(&r, "county_tax_rate")?,
                            taxable_amount: taxable,
                            tax_amount: amt,
                        });
                    }
                }
                if let (Some(r), Some(a)) = (bd.city_tax_rate, bd.city_tax_collectable) {
                    let amt = parse_json_decimal(&a, "city_tax_collectable")?;
                    if !amt.is_zero() {
                        jurisdictions.push(ExternalTaxJurisdictionLine {
                            jurisdiction: req.ship_to.city.clone(),
                            tax_name: "City Sales Tax".to_string(),
                            rate: parse_json_decimal(&r, "city_tax_rate")?,
                            taxable_amount: taxable,
                            tax_amount: amt,
                        });
                    }
                }
            }

            let gross_subtotal = subtotal + req.shipping_amount;
            Ok(ExternalTaxQuote {
                provider: "taxjar".to_string(),
                transaction_id: req.transaction_code.clone(),
                subtotal: gross_subtotal,
                total_tax,
                effective_rate,
                grand_total: gross_subtotal + total_tax,
                live_provider_called: true,
                committed: false,
                jurisdictions,
                warnings: Vec::new(),
            })
        })
    }
}

// ============================================================================
// Stripe Tax Adapter (`POST /v1/tax/calculations`)
// ============================================================================

/// Configuration for [`StripeTaxAdapter`].
#[derive(Debug, Clone)]
pub struct StripeTaxConfig {
    pub base_url: String,
    pub secret_key: String,
    pub mode: TaxExecutionMode,
    pub timeout_secs: u64,
}

impl StripeTaxConfig {
    pub fn live(base_url: impl Into<String>, secret_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            secret_key: secret_key.into(),
            mode: TaxExecutionMode::Live,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }

    pub fn explicit_offline() -> Self {
        Self {
            base_url: STRIPE_TAX_PRODUCTION_BASE_URL.to_string(),
            secret_key: String::new(),
            mode: TaxExecutionMode::ExplicitOfflineLocal,
            timeout_secs: DEFAULT_HTTP_TIMEOUT_SECS,
        }
    }
}

/// Live async HTTP adapter for Stripe Tax (`POST /v1/tax/calculations`).
#[derive(Debug, Clone)]
pub struct StripeTaxAdapter {
    client: reqwest::Client,
    base_url: String,
    secret_key: String,
    mode: TaxExecutionMode,
}

impl StripeTaxAdapter {
    pub fn new(config: StripeTaxConfig) -> AdapterResult<Self> {
        let base_url = normalize_base_url(&config.base_url, "stripe_tax")?;
        let secret_key = if config.mode == TaxExecutionMode::Live {
            require_secret(&config.secret_key, "stripe_tax", "secret_key")?.to_string()
        } else {
            config.secret_key
        };
        let client = build_http_client(config.timeout_secs)?;
        Ok(Self {
            client,
            base_url,
            secret_key,
            mode: config.mode,
        })
    }
}

#[derive(Debug, Deserialize)]
struct StripeTaxCalcRaw {
    id: String,
    amount_total: i64,
    tax_amount_exclusive: i64,
    #[serde(default)]
    tax_breakdown: Vec<StripeTaxBreakdownRaw>,
}

#[derive(Debug, Deserialize)]
struct StripeTaxBreakdownRaw {
    amount: i64,
    taxable_amount: i64,
    tax_rate_details: StripeTaxRateDetailsRaw,
}

#[derive(Debug, Deserialize)]
struct StripeTaxRateDetailsRaw {
    country: String,
    #[serde(default)]
    state: Option<String>,
    percentage_decimal: Value,
    #[serde(default)]
    tax_type: Option<String>,
}

impl ExternalTaxAdapter for StripeTaxAdapter {
    fn provider_name(&self) -> &'static str {
        "stripe_tax"
    }

    fn execution_mode(&self) -> TaxExecutionMode {
        self.mode
    }

    fn calculate_tax<'a>(
        &'a self,
        req: &'a ExternalTaxRequest,
    ) -> BoxFuture<'a, AdapterResult<ExternalTaxQuote>> {
        Box::pin(async move {
            if self.mode == TaxExecutionMode::ExplicitOfflineLocal {
                return calculate_explicit_offline_us_tax("stripe_tax", req);
            }
            if req.lines.is_empty() {
                return Err(AdapterError::InvalidInput(
                    "Stripe Tax calculation requires at least one line".to_string(),
                ));
            }
            let ccy = req.currency.trim().to_ascii_lowercase();
            let mut form: Vec<(String, String)> = vec![
                ("currency".to_string(), ccy),
                (
                    "customer_details[address][line1]".to_string(),
                    req.ship_to.street.clone(),
                ),
                (
                    "customer_details[address][city]".to_string(),
                    req.ship_to.city.clone(),
                ),
                (
                    "customer_details[address][state]".to_string(),
                    req.ship_to.state.clone(),
                ),
                (
                    "customer_details[address][postal_code]".to_string(),
                    req.ship_to.postal_code.clone(),
                ),
                (
                    "customer_details[address][country]".to_string(),
                    req.ship_to.country.clone(),
                ),
                (
                    "customer_details[address_source]".to_string(),
                    "shipping".to_string(),
                ),
            ];
            for (idx, line) in req.lines.iter().enumerate() {
                form.push((
                    format!("line_items[{idx}][amount]"),
                    decimal_to_cents(line.amount)?.to_string(),
                ));
                form.push((format!("line_items[{idx}][reference]"), line.line_id.clone()));
                if let Some(ref tc) = line.tax_code {
                    form.push((format!("line_items[{idx}][tax_code]"), tc.clone()));
                }
            }
            if req.shipping_amount > Decimal::ZERO {
                form.push((
                    "shipping_cost[amount]".to_string(),
                    decimal_to_cents(req.shipping_amount)?.to_string(),
                ));
            }

            let mut http_req = self
                .client
                .post(format!("{}/v1/tax/calculations", self.base_url))
                .bearer_auth(&self.secret_key)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form_urlencode(&form));
            if let Some(ref idem) = req.idempotency_key {
                http_req = http_req.header("Idempotency-Key", idem);
            }

            let resp = http_req.send().await?;
            let raw: StripeTaxCalcRaw = ensure_success_json("stripe_tax", resp).await?;
            let total_tax = cents_to_decimal(raw.tax_amount_exclusive);
            let grand_total = cents_to_decimal(raw.amount_total);
            let subtotal = grand_total - total_tax;
            let effective_rate = if subtotal > Decimal::ZERO {
                (total_tax / subtotal).round_dp(6)
            } else {
                Decimal::ZERO
            };

            let mut jurisdictions = Vec::with_capacity(raw.tax_breakdown.len());
            for item in raw.tax_breakdown {
                let pct = parse_json_decimal(&item.tax_rate_details.percentage_decimal, "pct")?;
                let rate = (pct / Decimal::from(100)).round_dp(6);
                let juris = match item.tax_rate_details.state {
                    Some(st) => format!("{}-{st}", item.tax_rate_details.country),
                    None => item.tax_rate_details.country,
                };
                jurisdictions.push(ExternalTaxJurisdictionLine {
                    jurisdiction: juris,
                    tax_name: item
                        .tax_rate_details
                        .tax_type
                        .unwrap_or_else(|| "sales_tax".to_string()),
                    rate,
                    taxable_amount: cents_to_decimal(item.taxable_amount),
                    tax_amount: cents_to_decimal(item.amount),
                });
            }

            Ok(ExternalTaxQuote {
                provider: "stripe_tax".to_string(),
                transaction_id: raw.id,
                subtotal,
                total_tax,
                effective_rate,
                grand_total,
                live_provider_called: true,
                committed: false,
                jurisdictions,
                warnings: Vec::new(),
            })
        })
    }
}

// ============================================================================
// 50-State + DC Economic Nexus Tracker
// ============================================================================

/// How a state's revenue and transaction thresholds combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdCombinator {
    /// Sales threshold only (transaction-count prong repealed or never enacted).
    SalesOnly,
    /// Exceeding EITHER sales threshold OR transaction threshold triggers economic nexus.
    Or,
    /// Must exceed BOTH sales threshold AND transaction threshold (e.g., NY, CT).
    And,
    /// No general statewide sales tax (e.g., DE, MT, NH, OR, AK statewide).
    NoStatewideSalesTax,
}

/// Official state economic nexus threshold entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateNexusThreshold {
    pub state: &'static str,
    pub sales_threshold_usd: Option<u64>,
    pub transaction_threshold: Option<u64>,
    pub combinator: ThresholdCombinator,
    pub note: &'static str,
}

/// Official 50-state + DC post-Wayfair economic nexus threshold table (51 jurisdictions).
pub const US_ECONOMIC_NEXUS_THRESHOLDS: &[StateNexusThreshold] = &[
    StateNexusThreshold { state: "AL", sales_threshold_usd: Some(250_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$250,000 retail sales" },
    StateNexusThreshold { state: "AK", sales_threshold_usd: None, transaction_threshold: None, combinator: ThresholdCombinator::NoStatewideSalesTax, note: "No statewide sales tax (ARSSTC local $100k applies in participating municipalities)" },
    StateNexusThreshold { state: "AZ", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross sales" },
    StateNexusThreshold { state: "AR", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "CA", sales_threshold_usd: Some(500_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$500,000 total combined sales" },
    StateNexusThreshold { state: "CO", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 retail sales" },
    StateNexusThreshold { state: "CT", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::And, note: "$100,000 AND 200 retail transactions" },
    StateNexusThreshold { state: "DC", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 retail transactions" },
    StateNexusThreshold { state: "DE", sales_threshold_usd: None, transaction_threshold: None, combinator: ThresholdCombinator::NoStatewideSalesTax, note: "No statewide sales tax" },
    StateNexusThreshold { state: "FL", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 taxable remote sales" },
    StateNexusThreshold { state: "GA", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 retail transactions" },
    StateNexusThreshold { state: "HI", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "ID", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 cumulative sales" },
    StateNexusThreshold { state: "IL", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 separate transactions" },
    StateNexusThreshold { state: "IN", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross revenue" },
    StateNexusThreshold { state: "IA", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross revenue" },
    StateNexusThreshold { state: "KS", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 cumulative gross receipts" },
    StateNexusThreshold { state: "KY", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "LA", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross revenue" },
    StateNexusThreshold { state: "ME", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross sales" },
    StateNexusThreshold { state: "MD", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "MA", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 Massachusetts sales" },
    StateNexusThreshold { state: "MI", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "MN", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 retail sales" },
    StateNexusThreshold { state: "MS", sales_threshold_usd: Some(250_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$250,000 sales" },
    StateNexusThreshold { state: "MO", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross receipts" },
    StateNexusThreshold { state: "MT", sales_threshold_usd: None, transaction_threshold: None, combinator: ThresholdCombinator::NoStatewideSalesTax, note: "No statewide sales tax" },
    StateNexusThreshold { state: "NE", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 retail transactions" },
    StateNexusThreshold { state: "NV", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 retail transactions" },
    StateNexusThreshold { state: "NH", sales_threshold_usd: None, transaction_threshold: None, combinator: ThresholdCombinator::NoStatewideSalesTax, note: "No statewide sales tax" },
    StateNexusThreshold { state: "NJ", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "NM", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 taxable gross receipts" },
    StateNexusThreshold { state: "NY", sales_threshold_usd: Some(500_000), transaction_threshold: Some(100), combinator: ThresholdCombinator::And, note: "$500,000 AND 100 sales of tangible personal property" },
    StateNexusThreshold { state: "NC", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross sales" },
    StateNexusThreshold { state: "ND", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 taxable sales" },
    StateNexusThreshold { state: "OH", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "OK", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 aggregate sales" },
    StateNexusThreshold { state: "OR", sales_threshold_usd: None, transaction_threshold: None, combinator: ThresholdCombinator::NoStatewideSalesTax, note: "No statewide sales tax" },
    StateNexusThreshold { state: "PA", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross sales" },
    StateNexusThreshold { state: "RI", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "SC", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross revenue" },
    StateNexusThreshold { state: "SD", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross revenue" },
    StateNexusThreshold { state: "TN", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 sales" },
    StateNexusThreshold { state: "TX", sales_threshold_usd: Some(500_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$500,000 total Texas revenue" },
    StateNexusThreshold { state: "UT", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "VT", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "VA", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 retail transactions" },
    StateNexusThreshold { state: "WA", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 cumulative gross receipts" },
    StateNexusThreshold { state: "WV", sales_threshold_usd: Some(100_000), transaction_threshold: Some(200), combinator: ThresholdCombinator::Or, note: "$100,000 or 200 transactions" },
    StateNexusThreshold { state: "WI", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross sales" },
    StateNexusThreshold { state: "WY", sales_threshold_usd: Some(100_000), transaction_threshold: None, combinator: ThresholdCombinator::SalesOnly, note: "$100,000 gross revenue" },
];

/// Measurement period for evaluating economic nexus thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "year")]
pub enum NexusMeasurementWindow {
    Trailing12Months,
    CalendarYear(i32),
}

/// Economic nexus alert severity level per state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NexusAlertLevel {
    Safe,
    Approaching,
    Exceeded,
}

/// Single destination-state sale record fed into [`EconomicNexusTracker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateSaleRecord {
    pub state: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    #[serde(default = "default_one")]
    pub transaction_count: u64,
}

fn default_one() -> u64 {
    1
}

/// Per-state economic nexus evaluation summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateNexusEvaluation {
    pub state: String,
    pub status: NexusAlertLevel,
    pub no_statewide_sales_tax: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_sales: Decimal,
    pub transaction_count: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub sales_threshold: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_threshold: Option<u64>,
    pub combinator: ThresholdCombinator,
    #[serde(with = "rust_decimal::serde::str")]
    pub sales_pct: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub transaction_pct: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub effective_pct: Decimal,
    pub rule_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_required: Option<String>,
}

/// Complete 50-state + DC economic nexus report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconomicNexusReport {
    pub as_of: NaiveDate,
    pub window: NexusMeasurementWindow,
    pub approaching_threshold_pct: u32,
    pub states_evaluated: usize,
    pub exceeded_states: Vec<String>,
    pub approaching_states: Vec<String>,
    pub states: Vec<StateNexusEvaluation>,
}

/// Stateless 50-state + DC economic nexus threshold evaluator.
pub struct EconomicNexusTracker;

impl EconomicNexusTracker {
    /// Looks up the official threshold rule for a US state/DC code.
    pub fn threshold_for(state: &str) -> Option<&'static StateNexusThreshold> {
        let norm = state.trim().to_ascii_uppercase();
        US_ECONOMIC_NEXUS_THRESHOLDS
            .iter()
            .find(|t| t.state == norm)
    }

    /// Evaluates sales records across all 50 states + DC for `window` as of `as_of`.
    /// Alerts trigger at `Approaching` (`>= 80%`) and `Exceeded` (`>= 100%`).
    pub fn evaluate(
        sales: &[StateSaleRecord],
        as_of: NaiveDate,
        window: NexusMeasurementWindow,
    ) -> AdapterResult<EconomicNexusReport> {
        let mut totals: BTreeMap<String, (Decimal, u64)> = BTreeMap::new();
        let trailing_cutoff = as_of - Duration::days(365);

        for rec in sales {
            let state = rec.state.trim().to_ascii_uppercase();
            if Self::threshold_for(&state).is_none() {
                return Err(AdapterError::InvalidInput(format!(
                    "unrecognized US state code '{state}' in nexus evaluation"
                )));
            }
            let in_window = match window {
                NexusMeasurementWindow::Trailing12Months => {
                    rec.date > trailing_cutoff && rec.date <= as_of
                }
                NexusMeasurementWindow::CalendarYear(yr) => rec.date.year() == yr,
            };
            if !in_window {
                continue;
            }
            let entry = totals.entry(state).or_insert((Decimal::ZERO, 0));
            entry.0 += rec.amount;
            entry.1 = entry.1.saturating_add(rec.transaction_count);
        }

        let hundred = Decimal::from(100);
        let eighty = Decimal::from(80);
        let mut states_out = Vec::with_capacity(US_ECONOMIC_NEXUS_THRESHOLDS.len());
        let mut exceeded_states = Vec::new();
        let mut approaching_states = Vec::new();

        for rule in US_ECONOMIC_NEXUS_THRESHOLDS {
            let (gross_sales, txns) = totals
                .get(rule.state)
                .copied()
                .unwrap_or((Decimal::ZERO, 0));

            let sales_threshold = rule.sales_threshold_usd.map(Decimal::from);
            let sales_pct = match sales_threshold {
                Some(th) if th > Decimal::ZERO => ((gross_sales / th) * hundred).round_dp(2),
                _ => Decimal::ZERO,
            };
            let transaction_pct = rule.transaction_threshold.map(|th| {
                if th == 0 {
                    Decimal::ZERO
                } else {
                    ((Decimal::from(txns) / Decimal::from(th)) * hundred).round_dp(2)
                }
            });

            let (effective_pct, status, no_tax) = match rule.combinator {
                ThresholdCombinator::NoStatewideSalesTax => {
                    (Decimal::ZERO, NexusAlertLevel::Safe, true)
                }
                ThresholdCombinator::SalesOnly => {
                    let level = if sales_pct >= hundred {
                        NexusAlertLevel::Exceeded
                    } else if sales_pct >= eighty {
                        NexusAlertLevel::Approaching
                    } else {
                        NexusAlertLevel::Safe
                    };
                    (sales_pct, level, false)
                }
                ThresholdCombinator::Or => {
                    let eff = transaction_pct
                        .map(|tp| sales_pct.max(tp))
                        .unwrap_or(sales_pct);
                    let level = if eff >= hundred {
                        NexusAlertLevel::Exceeded
                    } else if eff >= eighty {
                        NexusAlertLevel::Approaching
                    } else {
                        NexusAlertLevel::Safe
                    };
                    (eff, level, false)
                }
                ThresholdCombinator::And => {
                    let tp = transaction_pct.unwrap_or(Decimal::ZERO);
                    let eff = sales_pct.min(tp);
                    let level = if sales_pct >= hundred && tp >= hundred {
                        NexusAlertLevel::Exceeded
                    } else if sales_pct >= eighty && tp >= eighty {
                        NexusAlertLevel::Approaching
                    } else {
                        NexusAlertLevel::Safe
                    };
                    (eff, level, false)
                }
            };

            let action_required = match status {
                NexusAlertLevel::Exceeded => {
                    exceeded_states.push(rule.state.to_string());
                    Some(format!(
                        "Economic nexus threshold exceeded in {} ({}); register for sales tax collection and filing.",
                        rule.state, rule.note
                    ))
                }
                NexusAlertLevel::Approaching => {
                    approaching_states.push(rule.state.to_string());
                    Some(format!(
                        "Approaching economic nexus threshold ({effective_pct}%) in {} ({}); monitor sales closely.",
                        rule.state, rule.note
                    ))
                }
                NexusAlertLevel::Safe => None,
            };

            states_out.push(StateNexusEvaluation {
                state: rule.state.to_string(),
                status,
                no_statewide_sales_tax: no_tax,
                gross_sales,
                transaction_count: txns,
                sales_threshold,
                transaction_threshold: rule.transaction_threshold,
                combinator: rule.combinator,
                sales_pct,
                transaction_pct,
                effective_pct,
                rule_note: rule.note.to_string(),
                action_required,
            });
        }

        Ok(EconomicNexusReport {
            as_of,
            window,
            approaching_threshold_pct: 80,
            states_evaluated: states_out.len(),
            exceeded_states,
            approaching_states,
            states: states_out,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn dec(s: &str) -> Decimal {
        s.parse().expect("valid decimal")
    }

    fn sample_tax_request() -> ExternalTaxRequest {
        ExternalTaxRequest {
            transaction_code: "INV-TAX-2026-01".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 6, 15).unwrap(),
            company_code: "US01".to_string(),
            customer_code: "CUST-OMAHA-1".to_string(),
            ship_from: TaxAddress {
                street: "100 Shop Ln".to_string(),
                city: "Omaha".to_string(),
                state: "NE".to_string(),
                postal_code: "68102".to_string(),
                country: "US".to_string(),
            },
            ship_to: TaxAddress {
                street: "400 Farnam St".to_string(),
                city: "Omaha".to_string(),
                state: "NE".to_string(),
                postal_code: "68102".to_string(),
                country: "US".to_string(),
            },
            lines: vec![ExternalTaxLine {
                line_id: "L1".to_string(),
                description: "Machined Pump Housing".to_string(),
                quantity: Decimal::ONE,
                amount: dec("1000.00"),
                tax_code: Some("P0000000".to_string()),
                item_category: Some(TaxableCategory::TangibleGoods),
            }],
            shipping_amount: dec("0.00"),
            currency: "USD".to_string(),
            commit: false,
            nexus_states: vec!["NE".to_string()],
            exemption_certificate_id: None,
            idempotency_key: Some("idem-tax-01".to_string()),
        }
    }

    #[tokio::test]
    async fn avalara_taxjar_stripe_tax_live_http_and_never_swallow_errors() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/api/v2/transactions/create"))
            .and(header("x-avalara-client", "bomcad;0.1;rust;1.0"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 9001,
                "code": "INV-TAX-2026-01",
                "totalAmount": 1000.00,
                "totalTax": 70.00,
                "status": "Temporary",
                "summary": [
                    {
                        "jurisName": "NEBRASKA",
                        "taxName": "NE STATE TAX",
                        "rate": 0.055,
                        "taxable": 1000.00,
                        "tax": 55.00
                    },
                    {
                        "jurisName": "OMAHA",
                        "taxName": "NE CITY TAX",
                        "rate": 0.015,
                        "taxable": 1000.00,
                        "tax": 15.00
                    }
                ]
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v2/taxes"))
            .and(header("authorization", "Bearer tj_live_token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "tax": {
                    "amount_to_collect": 70.00,
                    "rate": 0.07,
                    "taxable_amount": 1000.00,
                    "breakdown": {
                        "state_tax_rate": 0.055,
                        "state_tax_collectable": 55.00,
                        "city_tax_rate": 0.015,
                        "city_tax_collectable": 15.00
                    }
                }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v1/tax/calculations"))
            .and(header("authorization", "Bearer sk_tax_live"))
            .and(body_string_contains("line_items%5B0%5D%5Bamount%5D=100000"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "taxcalc_live_01",
                "amount_total": 107000,
                "tax_amount_exclusive": 7000,
                "tax_breakdown": [
                    {
                        "amount": 7000,
                        "taxable_amount": 100000,
                        "tax_rate_details": {
                            "country": "US",
                            "state": "NE",
                            "percentage_decimal": "7.0",
                            "tax_type": "sales_tax"
                        }
                    }
                ]
            })))
            .mount(&server)
            .await;

        let req = sample_tax_request();

        let av = AvalaraAdapter::new(AvalaraConfig::live(
            server.uri(),
            "acct-1",
            "lic-key-1",
            "US01",
        ))
        .expect("avalara");
        let q_av = av.calculate_tax(&req).await.expect("avalara quote");
        assert!(q_av.live_provider_called);
        assert_eq!(q_av.total_tax, dec("70.00"));
        assert_eq!(q_av.jurisdictions.len(), 2);

        let tj =
            TaxJarAdapter::new(TaxJarConfig::live(server.uri(), "tj_live_token")).expect("taxjar");
        let q_tj = tj.calculate_tax(&req).await.expect("taxjar quote");
        assert!(q_tj.live_provider_called);
        assert_eq!(q_tj.total_tax, dec("70.00"));
        assert_eq!(q_tj.jurisdictions.len(), 2);

        let st = StripeTaxAdapter::new(StripeTaxConfig::live(server.uri(), "sk_tax_live"))
            .expect("stripe tax");
        let q_st = st.calculate_tax(&req).await.expect("stripe tax quote");
        assert!(q_st.live_provider_called);
        assert_eq!(q_st.transaction_id, "taxcalc_live_01");
        assert_eq!(q_st.total_tax, dec("70.00"));

        // Verify live mode NEVER swallows HTTP 500 errors
        let err_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2/taxes"))
            .respond_with(ResponseTemplate::new(503).set_body_string("TaxJar unavailable"))
            .mount(&err_server)
            .await;
        let tj_err = TaxJarAdapter::new(TaxJarConfig::live(err_server.uri(), "tj_live_token"))
            .expect("taxjar err");
        let err = tj_err
            .calculate_tax(&req)
            .await
            .expect_err("must NOT silently swallow HTTP 503");
        assert!(matches!(
            err,
            AdapterError::UpstreamStatus { status: 503, .. }
        ));

        // Explicit offline mode uses deterministic bomcad-compliance calculation (Omaha NE 7.0% = $70.00)
        let av_offline =
            AvalaraAdapter::new(AvalaraConfig::explicit_offline("US01")).expect("offline avalara");
        let q_off = av_offline
            .calculate_tax(&req)
            .await
            .expect("explicit offline quote");
        assert!(!q_off.live_provider_called);
        assert_eq!(q_off.total_tax, dec("70.00"));
    }

    #[test]
    fn economic_nexus_tracker_covers_all_50_states_plus_dc_and_alerts_accurately() {
        assert_eq!(US_ECONOMIC_NEXUS_THRESHOLDS.len(), 51);
        let as_of = NaiveDate::from_ymd_opt(2026, 6, 30).unwrap();
        let sales = vec![
            // CA: $420,000 / $500,000 = 84% -> Approaching
            StateSaleRecord {
                state: "CA".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
                amount: dec("420000.00"),
                transaction_count: 40,
            },
            // TX: $515,000 / $500,000 = 103% -> Exceeded
            StateSaleRecord {
                state: "TX".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
                amount: dec("515000.00"),
                transaction_count: 15,
            },
            // NY: $600,000 sales BUT only 50 txns (< 100 AND threshold) -> Safe!
            StateSaleRecord {
                state: "NY".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 5, 10).unwrap(),
                amount: dec("600000.00"),
                transaction_count: 50,
            },
            // AL: $210,000 / $250,000 = 84% -> Approaching
            StateSaleRecord {
                state: "AL".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
                amount: dec("210000.00"),
                transaction_count: 10,
            },
            // MS: $260,000 / $250,000 = 104% -> Exceeded
            StateSaleRecord {
                state: "MS".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 2, 11).unwrap(),
                amount: dec("260000.00"),
                transaction_count: 12,
            },
            // NE: $20,000 sales but 210 txns (>= 200 OR threshold) -> Exceeded
            StateSaleRecord {
                state: "NE".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
                amount: dec("20000.00"),
                transaction_count: 210,
            },
            // OR: $900,000 sales, no statewide sales tax -> Safe
            StateSaleRecord {
                state: "OR".to_string(),
                date: NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
                amount: dec("900000.00"),
                transaction_count: 300,
            },
            // Outside trailing-12-month window (must be excluded!)
            StateSaleRecord {
                state: "WA".to_string(),
                date: NaiveDate::from_ymd_opt(2025, 1, 15).unwrap(),
                amount: dec("200000.00"),
                transaction_count: 50,
            },
        ];

        let report = EconomicNexusTracker::evaluate(
            &sales,
            as_of,
            NexusMeasurementWindow::Trailing12Months,
        )
        .expect("nexus report");

        assert_eq!(report.states_evaluated, 51);
        assert!(report.exceeded_states.contains(&"TX".to_string()));
        assert!(report.exceeded_states.contains(&"MS".to_string()));
        assert!(report.exceeded_states.contains(&"NE".to_string()));
        assert!(report.approaching_states.contains(&"CA".to_string()));
        assert!(report.approaching_states.contains(&"AL".to_string()));

        let ny = report.states.iter().find(|s| s.state == "NY").unwrap();
        assert_eq!(ny.status, NexusAlertLevel::Safe);
        let or = report.states.iter().find(|s| s.state == "OR").unwrap();
        assert_eq!(or.status, NexusAlertLevel::Safe);
        assert!(or.no_statewide_sales_tax);
        let wa = report.states.iter().find(|s| s.state == "WA").unwrap();
        assert_eq!(wa.status, NexusAlertLevel::Safe);
        assert_eq!(wa.gross_sales, Decimal::ZERO);

        // CalendarYear(2025) picks up WA $200,000 -> Exceeded
        let cy2025 = EconomicNexusTracker::evaluate(
            &sales,
            as_of,
            NexusMeasurementWindow::CalendarYear(2025),
        )
        .expect("cy2025 nexus report");
        assert_eq!(cy2025.exceeded_states, vec!["WA".to_string()]);
    }
}
