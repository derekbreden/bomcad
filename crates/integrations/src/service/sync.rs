//! Live pull sync for banking, commerce, and payment rails, plus payment link creation.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, BooksWorkspace, CreateInvoiceV3Request, ImportStatementOptionsRequest,
    InvoiceLineV2, PaymentLinkRequest as BooksPaymentLinkRequest, ProcessorPayoutRequest,
    RawStatementLine, RecordCustomerPaymentV2Request, StatementFormat, create_customer_invoice_v3,
    create_payment_link as books_create_payment_link, import_statement_with_options,
    list_customer_invoices, record_customer_payment, record_processor_payout, small_biz_accounts,
};
use bomcad_erp_core::CompanyCode;
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::adapters::banking::{
    BankAccountKind, BankFeedAdapter, BankSyncRequest, PLAID_PRODUCTION_BASE_URL, PlaidAdapter,
    PlaidConfig, TELLER_PRODUCTION_BASE_URL, TellerAdapter, TellerConfig,
};
use crate::adapters::commerce_shipping_comms::{
    CommerceAdapter, CommerceOrder, CommerceOrdersQuery, ShopifyAdapter, ShopifyConfig,
    WooCommerceAdapter, WooCommerceConfig,
};
use crate::adapters::payments::{
    PaymentLinkRequest, PaymentLinkResponse, PaymentRailAdapter, SQUARE_PRODUCTION_BASE_URL,
    STRIPE_PRODUCTION_BASE_URL, SquareAdapter, SquareConfig, StripeAdapter, StripeConfig,
};
use crate::service::{
    DEFAULT_VAULT_ACCOUNT_LABEL, ENV_SQUARE_ACCESS_TOKEN, ENV_SQUARE_BASE_URL,
    ENV_SQUARE_LOCATION_ID, ENV_STRIPE_BASE_URL, ENV_STRIPE_SECRET_KEY, IntegrationError,
    IntegrationResult, non_empty_env, normalize_provider_slug, open_tenant_books_workspace,
    vault_secret_field,
};
use crate::vault::TenantCredentialVault;

/// Request payload for triggering an integration pull sync.
#[derive(Debug, Default, Deserialize)]
pub struct IntegrationSyncInput {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub account_code: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

/// Request payload for creating a live payment link via Stripe or Square.
#[derive(Debug, Deserialize)]
pub struct CreatePaymentLinkInput {
    #[serde(default)]
    pub company: Option<String>,
    pub provider: String,
    #[serde(flatten)]
    pub request: PaymentLinkRequest,
}

/// Pulls transactions, orders, or payouts from a configured external provider into Books.
pub async fn sync_provider(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    vault: Option<&TenantCredentialVault>,
    company: &CompanyCode,
    sign_off: &ActionSignOff,
    provider_raw: &str,
    req: IntegrationSyncInput,
) -> IntegrationResult<Value> {
    let provider = normalize_provider_slug(provider_raw)?;
    let label = req
        .account_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VAULT_ACCOUNT_LABEL);
    let secret = vault.and_then(|v| v.get_credential(&provider, label).ok().flatten());
    let ws = open_tenant_books_workspace(db, tenant_dir, company)?;

    match provider.as_str() {
        "plaid" => {
            let client_id = vault_secret_field(secret.as_ref(), &["client_id"])
                .or_else(|| non_empty_env("BOMCAD_PLAID_CLIENT_ID"));
            let plaid_secret = vault_secret_field(secret.as_ref(), &["api_secret", "secret"])
                .or_else(|| non_empty_env("BOMCAD_PLAID_SECRET"));
            let access_token = vault_secret_field(
                secret.as_ref(),
                &["access_token", "api_key", "plaid_access_token"],
            )
            .or_else(|| non_empty_env("BOMCAD_PLAID_ACCESS_TOKEN"));
            let (Some(client_id), Some(plaid_secret), Some(access_token)) =
                (client_id, plaid_secret, access_token)
            else {
                return Err(IntegrationError::NotConfigured {
                    provider: "plaid".into(),
                    message: "Plaid bank feed is not configured (configure client_id, api_secret, and access_token in tenant credentials)".into(),
                });
            };
            let base_url = vault_secret_field(secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env("BOMCAD_PLAID_BASE_URL"))
                .unwrap_or_else(|| PLAID_PRODUCTION_BASE_URL.to_string());
            let adapter = PlaidAdapter::new(PlaidConfig::new(base_url, client_id, plaid_secret))?;
            let account_code = req
                .account_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(small_biz_accounts::CHECKING)
                .to_string();
            let account_kind = if account_code == small_biz_accounts::CREDIT_CARD {
                BankAccountKind::CreditCard
            } else {
                BankAccountKind::Depository
            };
            let sync_resp = adapter
                .sync_transactions(&BankSyncRequest {
                    access_token,
                    account_id: req.account_id.clone(),
                    account_kind,
                    cursor: req.cursor.clone(),
                    count: Some(250),
                    idempotency_key: None,
                })
                .await?;
            let lines: Vec<RawStatementLine> = sync_resp
                .transactions
                .iter()
                .map(|t| t.to_raw_statement_line())
                .collect();
            let imported_count = if lines.is_empty() {
                0
            } else {
                let imp = import_statement_with_options(
                    &ws,
                    ImportStatementOptionsRequest {
                        account_code: account_code.clone(),
                        format: StatementFormat::JsonLines,
                        source_label: format!("plaid-sync-{}", Utc::now().format("%Y%m%d")),
                        sign_convention: Some(account_kind.sign_convention()),
                        statement_id: None,
                        period_start: None,
                        period_end: None,
                        opening_balance: None,
                        closing_balance: None,
                        raw_content: None,
                        lines,
                        invert_signs: None,
                        csv_column_map: None,
                        sign_off: sign_off.clone(),
                    },
                )?;
                imp.imported_count
            };
            Ok(json!({
                "provider": "plaid",
                "status": "synced",
                "account_code": account_code,
                "fetched_count": sync_resp.transactions.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
                "next_cursor": sync_resp.next_cursor,
                "pages_fetched": sync_resp.pages_fetched,
            }))
        }
        "teller" => {
            let access_token = vault_secret_field(secret.as_ref(), &["access_token", "api_key"])
                .or_else(|| non_empty_env("BOMCAD_TELLER_ACCESS_TOKEN"));
            let Some(access_token) = access_token else {
                return Err(IntegrationError::NotConfigured {
                    provider: "teller".into(),
                    message: "Teller bank feed is not configured (configure access_token/api_key in tenant credentials)".into(),
                });
            };
            let base_url = vault_secret_field(secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env("BOMCAD_TELLER_BASE_URL"))
                .unwrap_or_else(|| TELLER_PRODUCTION_BASE_URL.to_string());
            let adapter = TellerAdapter::new(TellerConfig::new(base_url))?;
            let account_code = req
                .account_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(small_biz_accounts::CHECKING)
                .to_string();
            let account_kind = if account_code == small_biz_accounts::CREDIT_CARD {
                BankAccountKind::CreditCard
            } else {
                BankAccountKind::Depository
            };
            let sync_resp = adapter
                .sync_transactions(&BankSyncRequest {
                    access_token,
                    account_id: req
                        .account_id
                        .clone()
                        .or_else(|| vault_secret_field(secret.as_ref(), &["account_id"])),
                    account_kind,
                    cursor: req.cursor.clone(),
                    count: Some(250),
                    idempotency_key: None,
                })
                .await?;
            let lines: Vec<RawStatementLine> = sync_resp
                .transactions
                .iter()
                .map(|t| t.to_raw_statement_line())
                .collect();
            let imported_count = if lines.is_empty() {
                0
            } else {
                let imp = import_statement_with_options(
                    &ws,
                    ImportStatementOptionsRequest {
                        account_code: account_code.clone(),
                        format: StatementFormat::JsonLines,
                        source_label: format!("teller-sync-{}", Utc::now().format("%Y%m%d")),
                        sign_convention: Some(account_kind.sign_convention()),
                        statement_id: None,
                        period_start: None,
                        period_end: None,
                        opening_balance: None,
                        closing_balance: None,
                        raw_content: None,
                        lines,
                        invert_signs: None,
                        csv_column_map: None,
                        sign_off: sign_off.clone(),
                    },
                )?;
                imp.imported_count
            };
            Ok(json!({
                "provider": "teller",
                "status": "synced",
                "account_code": account_code,
                "fetched_count": sync_resp.transactions.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            }))
        }
        "shopify" => {
            let base_url =
                vault_secret_field(secret.as_ref(), &["base_url", "shop_url", "shop_domain"])
                    .or_else(|| non_empty_env("BOMCAD_SHOPIFY_BASE_URL"));
            let access_token = vault_secret_field(secret.as_ref(), &["access_token", "api_key"])
                .or_else(|| non_empty_env("BOMCAD_SHOPIFY_ACCESS_TOKEN"));
            let (Some(base_url), Some(access_token)) = (base_url, access_token) else {
                return Err(IntegrationError::NotConfigured {
                    provider: "shopify".into(),
                    message: "Shopify integration is not configured (configure base_url and access_token/api_key in tenant credentials)".into(),
                });
            };
            let adapter = ShopifyAdapter::new(ShopifyConfig::new(base_url, access_token))?;
            let orders = adapter
                .fetch_orders(&CommerceOrdersQuery {
                    since: req.from.clone(),
                    status: Some("any".to_string()),
                    limit: Some(100),
                })
                .await?;
            let imported_count =
                ingest_commerce_orders_into_books(&ws, "shopify", &orders, sign_off);
            Ok(json!({
                "provider": "shopify",
                "status": "synced",
                "fetched_count": orders.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            }))
        }
        "woocommerce" => {
            let base_url = vault_secret_field(secret.as_ref(), &["base_url", "store_url"])
                .or_else(|| non_empty_env("BOMCAD_WOOCOMMERCE_BASE_URL"));
            let ck = vault_secret_field(secret.as_ref(), &["consumer_key", "api_key"])
                .or_else(|| non_empty_env("BOMCAD_WOOCOMMERCE_CONSUMER_KEY"));
            let cs = vault_secret_field(secret.as_ref(), &["consumer_secret", "api_secret"])
                .or_else(|| non_empty_env("BOMCAD_WOOCOMMERCE_CONSUMER_SECRET"));
            let (Some(base_url), Some(ck), Some(cs)) = (base_url, ck, cs) else {
                return Err(IntegrationError::NotConfigured {
                    provider: "woocommerce".into(),
                    message: "WooCommerce integration is not configured (configure base_url, api_key, and api_secret in tenant credentials)".into(),
                });
            };
            let adapter = WooCommerceAdapter::new(WooCommerceConfig::new(base_url, ck, cs))?;
            let orders = adapter
                .fetch_orders(&CommerceOrdersQuery {
                    since: req.from.clone(),
                    status: None,
                    limit: Some(100),
                })
                .await?;
            let imported_count =
                ingest_commerce_orders_into_books(&ws, "woocommerce", &orders, sign_off);
            Ok(json!({
                "provider": "woocommerce",
                "status": "synced",
                "fetched_count": orders.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            }))
        }
        "stripe" => {
            let secret_key =
                vault_secret_field(secret.as_ref(), &["api_key", "api_secret", "secret_key"])
                    .or_else(|| non_empty_env(ENV_STRIPE_SECRET_KEY));
            let Some(secret_key) = secret_key else {
                return Err(IntegrationError::NotConfigured {
                    provider: "stripe".into(),
                    message: "Stripe integration is not configured (configure api_key in tenant credentials or BOMCAD_STRIPE_SECRET_KEY)".into(),
                });
            };
            let base_url = vault_secret_field(secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env(ENV_STRIPE_BASE_URL))
                .unwrap_or_else(|| STRIPE_PRODUCTION_BASE_URL.to_string());
            let adapter = StripeAdapter::new(StripeConfig::new(base_url, secret_key))?;
            let payouts = adapter.list_payouts(Some(50), None).await?;
            let mut imported_count = 0usize;
            for p in &payouts {
                if !p.status.eq_ignore_ascii_case("paid") || p.amount <= Decimal::ZERO {
                    continue;
                }
                let res = record_processor_payout(
                    &ws,
                    ProcessorPayoutRequest {
                        payout_id: format!("stripe-{}", p.payout_id),
                        date: p.arrival_date,
                        bank_account: req
                            .account_code
                            .clone()
                            .unwrap_or_else(|| small_biz_accounts::CHECKING.to_string()),
                        processor_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                        fee_account: small_biz_accounts::PROCESSOR_FEES.to_string(),
                        gross_collected: Some(p.amount),
                        items: Vec::new(),
                        direct_revenue_account: None,
                        fee_amount: Decimal::ZERO,
                        net_deposit: p.amount,
                        reference: format!("Stripe payout {}", p.payout_id),
                        sign_off: sign_off.clone(),
                    },
                );
                if let Ok(r) = res
                    && !r.idempotent_replay
                {
                    imported_count += 1;
                }
            }
            Ok(json!({
                "provider": "stripe",
                "status": "synced",
                "fetched_count": payouts.len(),
                "imported_count": imported_count,
                "synced_count": imported_count,
            }))
        }
        "square" | "gusto" | "adp" | "avalara" | "taxjar" | "easypost" | "shipstation"
        | "resend" | "twilio" => {
            let has_creds = secret.as_ref().is_some_and(|s| !s.is_empty())
                || (provider == "square"
                    && non_empty_env(ENV_SQUARE_ACCESS_TOKEN).is_some()
                    && non_empty_env(ENV_SQUARE_LOCATION_ID).is_some());
            if !has_creds {
                return Err(IntegrationError::NotConfigured {
                    provider: provider.clone(),
                    message: format!(
                        "integration '{provider}' is not configured in tenant credentials; store valid credentials via PUT /integrations/credentials/{provider}"
                    ),
                });
            }
            Ok(json!({
                "provider": provider,
                "status": "credentials_verified",
                "configured": true,
                "synced_count": 0,
                "imported_count": 0,
            }))
        }
        other => Err(IntegrationError::Validation(format!(
            "unsupported integration sync provider '{other}'"
        ))),
    }
}

/// Creates a live Stripe or Square checkout link, failing closed when credentials are missing.
pub async fn create_payment_link(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    vault: Option<&TenantCredentialVault>,
    company: &CompanyCode,
    sign_off: &ActionSignOff,
    req: CreatePaymentLinkInput,
) -> IntegrationResult<PaymentLinkResponse> {
    let provider = req.provider.trim().to_ascii_lowercase();
    let vault_secret = vault.and_then(|v| {
        v.get_credential(&provider, DEFAULT_VAULT_ACCOUNT_LABEL)
            .ok()
            .flatten()
    });

    let link = match provider.as_str() {
        "stripe" => {
            let secret_key = vault_secret_field(
                vault_secret.as_ref(),
                &["api_key", "api_secret", "secret_key"],
            )
            .or_else(|| non_empty_env(ENV_STRIPE_SECRET_KEY));
            let Some(secret_key) = secret_key else {
                return Err(IntegrationError::NotConfigured {
                    provider: "stripe".into(),
                    message: "Stripe payment integration is not configured (configure tenant credentials or set BOMCAD_STRIPE_SECRET_KEY)".into(),
                });
            };
            let base_url = vault_secret_field(vault_secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env(ENV_STRIPE_BASE_URL))
                .unwrap_or_else(|| STRIPE_PRODUCTION_BASE_URL.to_string());
            let adapter = StripeAdapter::new(StripeConfig::new(base_url, secret_key))?;
            adapter.create_payment_link(&req.request).await?
        }
        "square" => {
            let access_token =
                vault_secret_field(vault_secret.as_ref(), &["access_token", "api_key"])
                    .or_else(|| non_empty_env(ENV_SQUARE_ACCESS_TOKEN));
            let location_id = vault_secret_field(vault_secret.as_ref(), &["location_id"])
                .or_else(|| non_empty_env(ENV_SQUARE_LOCATION_ID));
            let (Some(access_token), Some(location_id)) = (access_token, location_id) else {
                return Err(IntegrationError::NotConfigured {
                    provider: "square".into(),
                    message: "Square payment integration is not configured (configure access_token & location_id in tenant credentials or set BOMCAD_SQUARE_ACCESS_TOKEN and BOMCAD_SQUARE_LOCATION_ID)".into(),
                });
            };
            let base_url = vault_secret_field(vault_secret.as_ref(), &["base_url"])
                .or_else(|| non_empty_env(ENV_SQUARE_BASE_URL))
                .unwrap_or_else(|| SQUARE_PRODUCTION_BASE_URL.to_string());
            let adapter =
                SquareAdapter::new(SquareConfig::new(base_url, access_token, location_id))?;
            adapter.create_payment_link(&req.request).await?
        }
        other => {
            return Err(IntegrationError::Validation(format!(
                "unsupported payment link provider '{other}'; expected 'stripe' or 'square'"
            )));
        }
    };

    if !req.request.invoice_id.trim().is_empty()
        && let Ok(ws) = open_tenant_books_workspace(db, tenant_dir, company)
    {
        let _ = books_create_payment_link(
            &ws,
            BooksPaymentLinkRequest {
                invoice_id: req.request.invoice_id.clone(),
                provider_checkout_url: Some(link.checkout_url.clone()),
                provider: Some(provider),
                sign_off: sign_off.clone(),
            },
        );
    }

    Ok(link)
}

fn ingest_commerce_orders_into_books(
    ws: &BooksWorkspace,
    provider: &str,
    orders: &[CommerceOrder],
    sign_off: &ActionSignOff,
) -> usize {
    let existing_invs: BTreeSet<String> = list_customer_invoices(ws, NaiveDate::MAX)
        .map(|r| r.invoices.into_iter().map(|i| i.invoice_id).collect())
        .unwrap_or_default();
    let mut imported = 0usize;
    for order in orders {
        let inv_id = format!("{}-{}", provider.to_ascii_uppercase(), order.order_id);
        if existing_invs.contains(&inv_id) || order.total_price <= Decimal::ZERO {
            continue;
        }
        let date = DateTime::parse_from_rfc3339(&order.created_at)
            .map(|dt| dt.date_naive())
            .unwrap_or_else(|_| Utc::now().date_naive());
        let lines: Vec<InvoiceLineV2> = if order.lines.is_empty() {
            vec![InvoiceLineV2 {
                part_id: String::new(),
                description: format!("{} order {}", provider, order.order_number),
                quantity: Decimal::ONE,
                unit_price: order.subtotal.max(order.total_price - order.total_tax),
                is_service: false,
                revenue_account: None,
                deduction_expense_account: None,
                dimensions: None,
                option_label: None,
            }]
        } else {
            order
                .lines
                .iter()
                .map(|l| InvoiceLineV2 {
                    part_id: l.sku.clone(),
                    description: l.title.clone(),
                    quantity: l.quantity,
                    unit_price: l.unit_price,
                    is_service: false,
                    revenue_account: None,
                    deduction_expense_account: None,
                    dimensions: None,
                    option_label: None,
                })
                .collect()
        };
        let cust_id = order
            .customer_email
            .clone()
            .unwrap_or_else(|| format!("{provider}-customer"));
        let res = create_customer_invoice_v3(
            ws,
            CreateInvoiceV3Request {
                invoice_id: inv_id.clone(),
                date,
                due_date: Some(date),
                customer_id: cust_id.clone(),
                customer_name: cust_id,
                shipment_id: None,
                estimate_id: None,
                selected_option_index: None,
                customer_po: Some(order.order_number.clone()),
                revenue_account: None,
                lines,
                dimensions: None,
                tax_amount: Some(order.total_tax),
                tax_note: format!("{provider} order tax"),
                ship_to_street: None,
                ship_to_city: None,
                ship_to_state: None,
                ship_to_postal_code: None,
                ship_to_country: Some("US".to_string()),
                marketplace_facilitator: false,
                auto_calculate_tax: false,
                item_category: None,
                exemption_certificate_id: None,
                nexus_states: Vec::new(),
                payment_link_url: None,
                sign_off: sign_off.clone(),
            },
        );
        if res.is_ok() {
            imported += 1;
            if order.financial_status.eq_ignore_ascii_case("paid") {
                let _ = record_customer_payment(
                    ws,
                    RecordCustomerPaymentV2Request {
                        payment_id: format!("PMT-{inv_id}"),
                        invoice_id: inv_id,
                        date,
                        amount: order.total_price,
                        deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                        tip_amount: None,
                        tip_account: None,
                        reference: format!("{provider} order {}", order.order_number),
                        sign_off: sign_off.clone(),
                    },
                );
            }
        }
    }
    imported
}
