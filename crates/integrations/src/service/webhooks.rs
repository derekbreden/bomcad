//! Cryptographically verified, idempotent webhook ingestion for Stripe, Shopify, Plaid,
//! Square, and WooCommerce.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, BooksWorkspace, CreateInvoiceV3Request, ImportStatementOptionsRequest,
    InvoiceLineV2, ProcessorPayoutRequest, RawStatementLine, RecognizeCustomerDepositRequest,
    RecordCustomerDepositRequest, RecordCustomerPaymentV2Request, StatementFormat,
    create_customer_invoice_v3, import_statement_with_options, list_customer_deposits,
    recognize_customer_deposit, record_customer_deposit, record_customer_payment,
    record_processor_payout, small_biz_accounts,
};
use bomcad_erp_core::{CompanyCode, EventEnvelope, EventStore};
use bomcad_master::{CompanyRecord, ListQuery, MasterStore};
use bomcad_platform_db::{TenantDb, WebhookIdempotencyRow};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::adapters::banking::verify_plaid_webhook;
use crate::adapters::commerce_shipping_comms::{
    verify_shopify_webhook, verify_woocommerce_webhook,
};
use crate::adapters::payments::{
    DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS, verify_square_signature, verify_stripe_signature,
};
use crate::adapters::sha256_hex as adapter_sha256_hex;
use crate::service::{
    DEFAULT_VAULT_ACCOUNT_LABEL, ENV_PLAID_WEBHOOK_SECRET, ENV_SHOPIFY_WEBHOOK_SECRET,
    ENV_SQUARE_WEBHOOK_SECRET, ENV_STRIPE_WEBHOOK_SECRET, ENV_WOOCOMMERCE_WEBHOOK_SECRET,
    IntegrationError, IntegrationResult, ensure_master_schema, non_empty_env,
    normalize_provider_slug, open_tenant_books_workspace, vault_secret_field,
};
use crate::vault::TenantCredentialVault;

/// Lowercased HTTP header map passed into webhook verification and ingestion.
#[derive(Debug, Default, Clone)]
pub struct WebhookHeaders(pub BTreeMap<String, String>);

impl WebhookHeaders {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn require(&self, name: &str) -> IntegrationResult<&str> {
        self.get(name).ok_or_else(|| {
            IntegrationError::Unauthorized(format!("missing required {name} signature header"))
        })
    }
}

/// Host lookup contract providing tenant storage and encrypted vaults to webhook verification.
pub trait WebhookTenantLookup {
    fn open_tenant(&self, slug: &str) -> IntegrationResult<(Arc<TenantDb>, PathBuf)>;
    fn open_vault(&self, slug: &str) -> Option<TenantCredentialVault>;
    fn list_tenant_slugs(&self) -> Vec<String>;
}

/// Verified webhook delivery outcome including an optional tenant notification payload.
pub struct WebhookOutcome {
    pub payload: Value,
    pub notify_tenant: Option<(String, Value)>,
}

fn env_webhook_secret_for_provider(provider: &str) -> Option<String> {
    match provider {
        "stripe" => non_empty_env(ENV_STRIPE_WEBHOOK_SECRET),
        "shopify" => non_empty_env(ENV_SHOPIFY_WEBHOOK_SECRET),
        "plaid" => non_empty_env(ENV_PLAID_WEBHOOK_SECRET),
        "square" => non_empty_env(ENV_SQUARE_WEBHOOK_SECRET),
        "woocommerce" => non_empty_env(ENV_WOOCOMMERCE_WEBHOOK_SECRET),
        _ => None,
    }
}

fn verify_provider_signature(
    provider: &str,
    secret: &str,
    headers: &WebhookHeaders,
    body: &[u8],
    now_unix: i64,
) -> IntegrationResult<Value> {
    match provider {
        "stripe" => {
            let sig = headers.require("stripe-signature")?;
            let verified = verify_stripe_signature(
                secret,
                sig,
                body,
                now_unix,
                DEFAULT_STRIPE_WEBHOOK_TOLERANCE_SECS,
            )?;
            Ok(json!({ "signature_timestamp": verified.timestamp }))
        }
        "shopify" => {
            let hmac = headers.require("x-shopify-hmac-sha256")?;
            verify_shopify_webhook(secret, hmac, body)?;
            let topic = headers.get("x-shopify-topic").map(ToOwned::to_owned);
            Ok(json!({ "topic": topic }))
        }
        "plaid" => {
            let hdr = headers.require("plaid-verification")?;
            let verified = verify_plaid_webhook(secret, hdr, body, now_unix, 300)?;
            Ok(json!({ "scheme": verified.scheme }))
        }
        "square" => {
            let sig = headers.require("x-square-hmacsha256-signature")?;
            let notif_url = headers.get("x-square-notification-url").unwrap_or("");
            verify_square_signature(secret, notif_url, sig, body)?;
            Ok(json!({}))
        }
        "woocommerce" => {
            let sig = headers.require("x-wc-webhook-signature")?;
            verify_woocommerce_webhook(secret, sig, body)?;
            Ok(json!({}))
        }
        other => Err(IntegrationError::Validation(format!(
            "unsupported webhook provider '{other}'"
        ))),
    }
}

fn resolve_tenant_default_company(db: &TenantDb) -> CompanyCode {
    if let Ok(page) = db.with_reader(|conn| {
        MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(1),
                ..Default::default()
            },
        )
    }) && let Some(first) = page.items.into_iter().next()
    {
        return first.data.company_code;
    }
    if let Ok(known) = db.known_companies()
        && let Some(first) = known.into_iter().next()
    {
        return first;
    }
    CompanyCode::new("US01")
}

fn extract_external_event_id(
    provider: &str,
    headers: &WebhookHeaders,
    event: &Value,
    payload_sha256: &str,
) -> String {
    match provider {
        "stripe" => event
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("stripe-{}", &payload_sha256[..16])),
        "shopify" => headers
            .get("x-shopify-webhook-id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                let topic = headers.get("x-shopify-topic").unwrap_or("event");
                event.get("id").map(|id| {
                    let id_s = id
                        .as_str()
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| id.to_string());
                    format!("shopify-{topic}-{id_s}")
                })
            })
            .unwrap_or_else(|| format!("shopify-{}", &payload_sha256[..16])),
        "plaid" => {
            let item = event
                .get("item_id")
                .and_then(Value::as_str)
                .unwrap_or("item");
            let wtype = event
                .get("webhook_type")
                .and_then(Value::as_str)
                .unwrap_or("TRANSACTIONS");
            let wcode = event
                .get("webhook_code")
                .and_then(Value::as_str)
                .unwrap_or("UPDATE");
            format!("plaid-{item}-{wtype}-{wcode}-{}", &payload_sha256[..12])
        }
        _ => event
            .get("event_id")
            .or_else(|| event.get("id"))
            .and_then(|v| {
                v.as_str()
                    .map(ToOwned::to_owned)
                    .or_else(|| Some(v.to_string()))
            })
            .unwrap_or_else(|| format!("{provider}-{}", &payload_sha256[..16])),
    }
}

fn parse_json_decimal_opt(val: Option<&Value>) -> Option<Decimal> {
    match val? {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

fn parse_cents_opt(val: Option<&Value>) -> Option<Decimal> {
    let cents = val?.as_i64()?;
    Some((Decimal::from(cents) / Decimal::from(100)).round_dp(2))
}

fn date_from_unix_or_iso(val: Option<&Value>) -> NaiveDate {
    if let Some(v) = val {
        if let Some(ts) = v.as_i64()
            && let Some(dt) = DateTime::<Utc>::from_timestamp(ts, 0)
        {
            return dt.date_naive();
        }
        if let Some(s) = v.as_str() {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return dt.date_naive();
            }
            if trimmed.len() >= 10
                && let Ok(d) = NaiveDate::parse_from_str(&trimmed[..10], "%Y-%m-%d")
            {
                return d;
            }
        }
    }
    Utc::now().date_naive()
}

fn ingest_verified_webhook_event(
    ws: &BooksWorkspace,
    db: &TenantDb,
    provider: &str,
    headers: &WebhookHeaders,
    event: &Value,
    external_event_id: &str,
) -> Value {
    let sign_off = ActionSignOff::owner_confirmed(format!("{provider}-webhook"));
    match provider {
        "stripe" => {
            let ev_type = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let obj = event
                .get("data")
                .and_then(|d| d.get("object"))
                .unwrap_or(&Value::Null);
            let meta = obj.get("metadata").unwrap_or(&Value::Null);
            let date = date_from_unix_or_iso(
                obj.get("arrival_date")
                    .or_else(|| obj.get("created"))
                    .or_else(|| event.get("created")),
            );

            match ev_type {
                "checkout.session.completed"
                | "payment_intent.succeeded"
                | "charge.succeeded" => {
                    let amount = parse_cents_opt(
                        obj.get("amount_total")
                            .or_else(|| obj.get("amount_received"))
                            .or_else(|| obj.get("amount")),
                    )
                    .or_else(|| parse_json_decimal_opt(meta.get("amount")))
                    .unwrap_or(Decimal::ZERO);
                    let invoice_id = meta
                        .get("invoice_id")
                        .or_else(|| obj.get("client_reference_id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());

                    if amount > Decimal::ZERO
                        && let Some(inv_id) = invoice_id
                        && let Ok(pmt) = record_customer_payment(
                            ws,
                            RecordCustomerPaymentV2Request {
                                payment_id: format!("STRIPE-{external_event_id}"),
                                invoice_id: inv_id.to_string(),
                                date,
                                amount,
                                deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                                tip_amount: None,
                                tip_account: None,
                                reference: format!("Stripe {ev_type} {external_event_id}"),
                                sign_off: sign_off.clone(),
                            },
                        )
                    {
                        return json!({
                            "action": "books.payments.collect",
                            "invoice_id": inv_id,
                            "payment_id": pmt.settlement_id,
                            "journal_entry_id": pmt.journal.entry.id,
                            "amount": amount.to_string(),
                        });
                    }

                    if amount > Decimal::ZERO {
                        let cust_id = meta
                            .get("customer_id")
                            .or_else(|| obj.get("customer"))
                            .and_then(Value::as_str)
                            .unwrap_or("STRIPE-CUSTOMER")
                            .to_string();
                        let cust_name = obj
                            .get("customer_details")
                            .and_then(|c| c.get("name").or_else(|| c.get("email")))
                            .or_else(|| obj.get("customer_email"))
                            .and_then(Value::as_str)
                            .unwrap_or(&cust_id)
                            .to_string();
                        if let Ok(dep) = record_customer_deposit(
                            ws,
                            RecordCustomerDepositRequest {
                                deposit_id: format!("DEP-STRIPE-{external_event_id}"),
                                date,
                                customer_id: cust_id,
                                customer_name: cust_name,
                                amount,
                                deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                                deferred_revenue_account: None,
                                target_revenue_account: None,
                                reference_order_id: invoice_id.map(ToOwned::to_owned),
                                description: format!("Stripe {ev_type} ({external_event_id})"),
                                dimensions: None,
                                sign_off: sign_off.clone(),
                            },
                        ) {
                            return json!({
                                "action": "books.deposits.record",
                                "deposit_id": dep.deposit_id,
                                "journal_entry_id": dep.journal_entry_id,
                                "amount": amount.to_string(),
                            });
                        }
                    }
                }
                "payout.paid" => {
                    let net_deposit = parse_cents_opt(obj.get("amount")).unwrap_or(Decimal::ZERO);
                    let fee_amount =
                        parse_cents_opt(meta.get("fee_cents")).unwrap_or(Decimal::ZERO);
                    let gross_collected = net_deposit + fee_amount;
                    if net_deposit > Decimal::ZERO
                        && let Ok(res) = record_processor_payout(
                            ws,
                            ProcessorPayoutRequest {
                                payout_id: format!("STRIPE-PO-{external_event_id}"),
                                date,
                                bank_account: small_biz_accounts::CHECKING.to_string(),
                                processor_account: small_biz_accounts::PROCESSOR_CLEARING
                                    .to_string(),
                                fee_account: small_biz_accounts::PROCESSOR_FEES.to_string(),
                                gross_collected: Some(gross_collected),
                                items: Vec::new(),
                                direct_revenue_account: None,
                                fee_amount,
                                net_deposit,
                                reference: format!("Stripe payout {external_event_id}"),
                                sign_off: sign_off.clone(),
                            },
                        )
                    {
                        return json!({
                            "action": "books.payments.payout",
                            "payout_id": res.payout_id,
                            "journal_entry_ids": res.journal_entry_ids,
                            "net_deposit": net_deposit.to_string(),
                        });
                    }
                }
                _ => {}
            }
        }
        "shopify" => {
            let topic = headers
                .get("x-shopify-topic")
                .unwrap_or("orders/create")
                .trim()
                .to_ascii_lowercase();
            let order_id = event
                .get("id")
                .map(|v| {
                    v.as_str()
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_else(|| external_event_id.to_string());
            let order_name = event
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&order_id)
                .to_string();
            let date = date_from_unix_or_iso(event.get("created_at"));
            let total_price =
                parse_json_decimal_opt(event.get("total_price")).unwrap_or(Decimal::ZERO);
            let total_tax = parse_json_decimal_opt(event.get("total_tax")).unwrap_or(Decimal::ZERO);
            let tags_low = event
                .get("tags")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_preorder = tags_low.contains("pre-order") || tags_low.contains("preorder");

            if topic == "orders/fulfilled" {
                if let Ok(deposits) = list_customer_deposits(ws)
                    && let Some(dep) = deposits.into_iter().find(|d| {
                        d.remaining_amount > Decimal::ZERO
                            && d.reference_order_id.as_deref() == Some(order_id.as_str())
                    })
                    && let Ok(rec) = recognize_customer_deposit(
                        ws,
                        RecognizeCustomerDepositRequest {
                            recognition_id: format!("REC-SHOP-{order_id}"),
                            deposit_id: dep.deposit_id.clone(),
                            date,
                            amount: dep.remaining_amount,
                            revenue_account: None,
                            apply_to_invoice_id: None,
                            memo: format!("Shopify fulfillment recognition for {order_name}"),
                            dimensions: None,
                            sign_off: sign_off.clone(),
                        },
                    )
                {
                    return json!({
                        "action": "books.deposits.recognize",
                        "deposit_id": dep.deposit_id,
                        "journal_entry_id": rec.journal_entry_id,
                        "recognized_amount": rec.recognized_amount.to_string(),
                        "remaining_amount": rec.remaining_amount.to_string(),
                    });
                }
            } else if total_price > Decimal::ZERO {
                let cust_id = event
                    .get("customer")
                    .and_then(|c| c.get("id"))
                    .map(|v| {
                        v.as_str()
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .or_else(|| {
                        event
                            .get("email")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_else(|| format!("SHOPIFY-{order_id}"));
                let cust_name = event
                    .get("customer")
                    .and_then(|c| {
                        let first = c.get("first_name").and_then(Value::as_str).unwrap_or("");
                        let last = c.get("last_name").and_then(Value::as_str).unwrap_or("");
                        let full = format!("{first} {last}").trim().to_string();
                        if full.is_empty() {
                            c.get("email").and_then(Value::as_str).map(ToOwned::to_owned)
                        } else {
                            Some(full)
                        }
                    })
                    .unwrap_or_else(|| cust_id.clone());

                if is_preorder {
                    if let Ok(dep) = record_customer_deposit(
                        ws,
                        RecordCustomerDepositRequest {
                            deposit_id: format!("DEP-SHOP-{order_id}"),
                            date,
                            customer_id: cust_id,
                            customer_name: cust_name,
                            amount: total_price,
                            deposit_account: small_biz_accounts::PROCESSOR_CLEARING.to_string(),
                            deferred_revenue_account: None,
                            target_revenue_account: None,
                            reference_order_id: Some(order_id.clone()),
                            description: format!("Shopify pre-order {order_name}"),
                            dimensions: None,
                            sign_off: sign_off.clone(),
                        },
                    ) {
                        return json!({
                            "action": "books.deposits.record",
                            "deposit_id": dep.deposit_id,
                            "journal_entry_id": dep.journal_entry_id,
                            "amount": total_price.to_string(),
                        });
                    }
                } else {
                    let ship = event.get("shipping_address").unwrap_or(&Value::Null);
                    let mut lines: Vec<InvoiceLineV2> = event
                        .get("line_items")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    let qty = parse_json_decimal_opt(item.get("quantity"))
                                        .unwrap_or(Decimal::ONE);
                                    let price = parse_json_decimal_opt(item.get("price"))?;
                                    Some(InvoiceLineV2 {
                                        part_id: item
                                            .get("sku")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                        description: item
                                            .get("title")
                                            .or_else(|| item.get("name"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("Shopify Item")
                                            .to_string(),
                                        quantity: qty,
                                        unit_price: price,
                                        is_service: false,
                                        revenue_account: None,
                                        deduction_expense_account: None,
                                        dimensions: None,
                                        option_label: None,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if lines.is_empty() {
                        lines.push(InvoiceLineV2 {
                            part_id: String::new(),
                            description: format!("Shopify order {order_name}"),
                            quantity: Decimal::ONE,
                            unit_price: (total_price - total_tax).max(Decimal::ZERO),
                            is_service: false,
                            revenue_account: None,
                            deduction_expense_account: None,
                            dimensions: None,
                            option_label: None,
                        });
                    }
                    let inv_id = format!("SHOP-{order_id}");
                    if let Ok(inv) = create_customer_invoice_v3(
                        ws,
                        CreateInvoiceV3Request {
                            invoice_id: inv_id.clone(),
                            date,
                            due_date: Some(date),
                            customer_id: cust_id,
                            customer_name: cust_name,
                            shipment_id: None,
                            estimate_id: None,
                            selected_option_index: None,
                            customer_po: Some(order_name.clone()),
                            revenue_account: None,
                            lines,
                            dimensions: None,
                            tax_amount: Some(total_tax),
                            tax_note: "Shopify order sales tax".to_string(),
                            ship_to_street: ship
                                .get("address1")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_city: ship
                                .get("city")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_state: ship
                                .get("province_code")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_postal_code: ship
                                .get("zip")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            ship_to_country: ship
                                .get("country_code")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                                .or_else(|| Some("US".to_string())),
                            marketplace_facilitator: false,
                            auto_calculate_tax: false,
                            item_category: None,
                            exemption_certificate_id: None,
                            nexus_states: Vec::new(),
                            payment_link_url: None,
                            sign_off: sign_off.clone(),
                        },
                    ) {
                        let fin_status = event
                            .get("financial_status")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let mut payment_id = None;
                        if (fin_status.eq_ignore_ascii_case("paid") || topic == "orders/paid")
                            && let Ok(pmt) = record_customer_payment(
                                ws,
                                RecordCustomerPaymentV2Request {
                                    payment_id: format!("PMT-{inv_id}"),
                                    invoice_id: inv_id.clone(),
                                    date,
                                    amount: inv.grand_total,
                                    deposit_account: small_biz_accounts::PROCESSOR_CLEARING
                                        .to_string(),
                                    tip_amount: None,
                                    tip_account: None,
                                    reference: format!("Shopify {order_name}"),
                                    sign_off: sign_off.clone(),
                                },
                            )
                        {
                            payment_id = Some(pmt.settlement_id);
                        }
                        return json!({
                            "action": "books.invoices.create",
                            "invoice_id": inv.invoice_id,
                            "journal_entry_id": inv.journal_entry_id,
                            "payment_id": payment_id,
                            "ship_to_state": inv.ship_to_state,
                        });
                    }
                }
            }
        }
        "plaid" => {
            let account_code = event
                .get("account_code")
                .and_then(Value::as_str)
                .unwrap_or(small_biz_accounts::CHECKING)
                .to_string();
            if let Some(txns) = event.get("transactions").and_then(Value::as_array) {
                let mut raw_lines = Vec::new();
                for t in txns {
                    let Some(amt) = parse_json_decimal_opt(t.get("amount")) else {
                        continue;
                    };
                    let date = date_from_unix_or_iso(t.get("date"));
                    let desc = t
                        .get("name")
                        .or_else(|| t.get("description"))
                        .and_then(Value::as_str)
                        .unwrap_or("Plaid transaction")
                        .to_string();
                    raw_lines.push(RawStatementLine {
                        date,
                        external_id: t
                            .get("transaction_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: desc,
                        amount: amt,
                        pending: t.get("pending").and_then(Value::as_bool).unwrap_or(false),
                        replaces_pending_id: None,
                        removed: false,
                        check_number: None,
                    });
                }
                if !raw_lines.is_empty()
                    && let Ok(imp) = import_statement_with_options(
                        ws,
                        ImportStatementOptionsRequest {
                            account_code: account_code.clone(),
                            format: StatementFormat::JsonLines,
                            source_label: format!("plaid-webhook-{external_event_id}"),
                            sign_convention: None,
                            statement_id: Some(external_event_id.to_string()),
                            period_start: None,
                            period_end: None,
                            opening_balance: None,
                            closing_balance: None,
                            raw_content: None,
                            lines: raw_lines,
                            invert_signs: None,
                            csv_column_map: None,
                            sign_off: sign_off.clone(),
                        },
                    )
                {
                    return json!({
                        "action": "books.statements.import",
                        "account_code": account_code,
                        "imported_count": imp.imported_count,
                    });
                }
            }
        }
        _ => {}
    }

    let audit_ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        format!("{provider}-webhook"),
        "bomcad-integrations-webhook",
        "integration_webhook",
        external_event_id.to_string(),
        format!("integration.webhook.{provider}"),
        json!({
            "provider": provider,
            "external_event_id": external_event_id,
            "event_type": event.get("type").or_else(|| event.get("webhook_code")),
            "received_at": Utc::now(),
        }),
    );
    let _ = db.append(&[audit_ev]);
    json!({
        "action": "integration.webhook.recorded",
        "external_event_id": external_event_id,
    })
}

/// Verifies cryptographic signature, deduplicates, and ingests a tenant-scoped webhook payload.
pub fn process_tenant_webhook(
    lookup: &dyn WebhookTenantLookup,
    tenant: &str,
    provider_raw: &str,
    headers: &WebhookHeaders,
    body: &[u8],
    now_unix: i64,
) -> IntegrationResult<WebhookOutcome> {
    let provider = normalize_provider_slug(provider_raw)?;
    let (db, tenant_dir) = lookup.open_tenant(tenant)?;
    ensure_master_schema(&db)?;

    let vault_secret = lookup.open_vault(tenant).and_then(|v| {
        v.get_credential(&provider, DEFAULT_VAULT_ACCOUNT_LABEL)
            .ok()
            .flatten()
    });
    let secret = vault_secret_field(vault_secret.as_ref(), &["webhook_secret", "api_secret"])
        .or_else(|| env_webhook_secret_for_provider(&provider))
        .ok_or_else(|| {
            IntegrationError::Unauthorized(format!(
                "{provider} webhook signing secret is not configured for tenant '{tenant}'"
            ))
        })?;

    let verify_meta = verify_provider_signature(&provider, &secret, headers, body, now_unix)?;
    let event: Value = serde_json::from_slice(body)
        .map_err(|e| IntegrationError::Validation(format!("invalid webhook JSON body: {e}")))?;
    let payload_sha256 = adapter_sha256_hex(body);
    let external_event_id = extract_external_event_id(&provider, headers, &event, &payload_sha256);

    if let Some(existing) = db.check_webhook_idempotency(&provider, &external_event_id)? {
        return Ok(WebhookOutcome {
            payload: json!({
                "received": true,
                "verified": true,
                "duplicate": true,
                "tenant": tenant,
                "provider": provider,
                "external_event_id": external_event_id,
                "status": existing.status,
            }),
            notify_tenant: None,
        });
    }

    let company = resolve_tenant_default_company(&db);
    let claimed = db.record_webhook_idempotency(&WebhookIdempotencyRow {
        provider: provider.clone(),
        external_event_id: external_event_id.clone(),
        company: Some(company.as_str().to_string()),
        payload_sha256,
        status: "processing".to_string(),
        processed_at: Utc::now().to_rfc3339(),
        response_json: None,
    })?;

    if !claimed {
        return Ok(WebhookOutcome {
            payload: json!({
                "received": true,
                "verified": true,
                "duplicate": true,
                "tenant": tenant,
                "provider": provider,
                "external_event_id": external_event_id,
            }),
            notify_tenant: None,
        });
    }

    let ws = open_tenant_books_workspace(&db, &tenant_dir, &company)?;
    let ingestion =
        ingest_verified_webhook_event(&ws, &db, &provider, headers, &event, &external_event_id);

    let mut response_payload = json!({
        "received": true,
        "verified": true,
        "duplicate": false,
        "tenant": tenant,
        "company": company.as_str(),
        "provider": provider,
        "external_event_id": external_event_id,
        "event_id": event.get("id"),
        "event_type": event.get("type").or_else(|| event.get("webhook_code")),
        "ingestion": ingestion,
    });
    if let (Some(dst), Some(src)) = (response_payload.as_object_mut(), verify_meta.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }

    let response_str = serde_json::to_string(&response_payload).ok();
    let _ = db.update_webhook_idempotency_status(
        &provider,
        &external_event_id,
        "processed",
        response_str.as_deref(),
    );

    Ok(WebhookOutcome {
        payload: response_payload,
        notify_tenant: Some((
            tenant.to_string(),
            json!({
                "kind": "integration.webhook_processed",
                "company": company.as_str(),
                "provider": provider,
                "external_event_id": external_event_id,
            }),
        )),
    })
}

fn find_matching_webhook_tenant(
    lookup: &dyn WebhookTenantLookup,
    provider: &str,
    headers: &WebhookHeaders,
    body: &[u8],
    now_unix: i64,
) -> Option<String> {
    if let Some(hdr_tenant) = headers
        .get("x-bomcad-tenant")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && lookup.open_tenant(hdr_tenant).is_ok()
    {
        return Some(hdr_tenant.to_string());
    }

    if let Ok(parsed) = serde_json::from_slice::<Value>(body) {
        let meta_tenant = parsed
            .get("data")
            .and_then(|d| d.get("object"))
            .and_then(|o| o.get("metadata"))
            .or_else(|| parsed.get("metadata"))
            .and_then(|m| m.get("tenant_slug").or_else(|| m.get("tenant")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(slug) = meta_tenant
            && lookup.open_tenant(slug).is_ok()
        {
            return Some(slug.to_string());
        }
    }

    for slug in lookup.list_tenant_slugs() {
        let vault_sec = lookup.open_vault(&slug).and_then(|v| {
            v.get_credential(provider, DEFAULT_VAULT_ACCOUNT_LABEL)
                .ok()
                .flatten()
        });
        if let Some(secret) =
            vault_secret_field(vault_sec.as_ref(), &["webhook_secret", "api_secret"])
            && verify_provider_signature(provider, &secret, headers, body, now_unix).is_ok()
        {
            return Some(slug);
        }
    }

    None
}

/// Processes a global signed webhook, routing to a matching tenant vault or env-configured verification.
pub fn process_global_webhook(
    lookup: &dyn WebhookTenantLookup,
    provider_raw: &str,
    headers: &WebhookHeaders,
    body: &[u8],
    now_unix: i64,
) -> IntegrationResult<WebhookOutcome> {
    let provider = normalize_provider_slug(provider_raw)
        .map_err(|_| IntegrationError::NotFound(format!("unknown webhook provider '{provider_raw}'")))?;
    if !matches!(
        provider.as_str(),
        "stripe" | "shopify" | "plaid" | "woocommerce" | "square"
    ) {
        return Err(IntegrationError::NotFound(format!(
            "unsupported webhook provider '{provider}'"
        )));
    }

    if let Some(tenant) = find_matching_webhook_tenant(lookup, &provider, headers, body, now_unix) {
        return process_tenant_webhook(lookup, &tenant, &provider, headers, body, now_unix);
    }

    let secret = env_webhook_secret_for_provider(&provider).ok_or_else(|| {
        IntegrationError::Unauthorized(format!("{provider} webhook signing secret is not configured"))
    })?;
    let verify_meta = verify_provider_signature(&provider, &secret, headers, body, now_unix)?;
    let event: Value = serde_json::from_slice(body)
        .map_err(|e| IntegrationError::Validation(format!("invalid {provider} webhook JSON: {e}")))?;
    let payload_sha256 = adapter_sha256_hex(body);
    let event_id = extract_external_event_id(&provider, headers, &event, &payload_sha256);

    let mut payload = json!({
        "received": true,
        "verified": true,
        "provider": provider,
        "event_id": event.get("id").cloned().unwrap_or(Value::String(event_id)),
        "event_type": event.get("type").or_else(|| event.get("webhook_code")),
    });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), verify_meta.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }

    Ok(WebhookOutcome {
        payload,
        notify_tenant: None,
    })
}
