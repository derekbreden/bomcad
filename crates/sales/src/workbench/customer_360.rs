//! B2B Customer 360 profile, credit utilization, quotes, orders, invoices, and audit history.

use std::collections::BTreeSet;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use bomcad_erp_core::{CustomerId, EventFilter, EventStore, Permission};
use bomcad_master::{QuoteEstimateRecord, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::workbench::{
    SalesWorkbenchHooks, WorkbenchCaller, WorkbenchError, WorkbenchResult, check_permission,
    document_matches_customer, is_credit_note_doc, is_open_sales_order_status, list_all_master,
    load_customer_for_order, resolve_company_code, resolved_payer_id, sales_order_open_value,
    unapplied_credit_from_doc,
};

/// Aggregates customer profile, contacts, credit exposure (open AR + open SO backlog),
/// quotes, sales orders, open invoices, and credit/block audit history.
pub fn get_customer_360(
    db: &Arc<TenantDb>,
    tenant: &str,
    tenant_dir: &Path,
    caller: &WorkbenchCaller<'_>,
    customer_id_raw: &str,
    company_opt: Option<&str>,
    hooks: &dyn SalesWorkbenchHooks,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let cust_key = CustomerId::new(customer_id_raw);
    let customer = load_customer_for_order(db, &company, &cust_key)?.ok_or_else(|| {
        WorkbenchError::NotFound(format!("customer '{customer_id_raw}' not found"))
    })?;

    let mut quotes: Vec<QuoteEstimateRecord> = list_all_master::<QuoteEstimateRecord>(db, &company)?
        .into_iter()
        .filter(|q| {
            q.customer_id == customer.id
                || q.customer_id.as_str().eq_ignore_ascii_case(&customer.code)
        })
        .collect();
    quotes.sort_by(|a, b| b.quote_date.cmp(&a.quote_date).then_with(|| b.id.cmp(&a.id)));

    let mut orders: Vec<SalesOrderRecord> = list_all_master::<SalesOrderRecord>(db, &company)?
        .into_iter()
        .filter(|o| caller.actor.can_access_scope(&company, Some(&o.plant_id)))
        .filter(|o| {
            let payer = resolved_payer_id(o);
            o.customer_id == customer.id
                || o.customer_id.as_str().eq_ignore_ascii_case(&customer.code)
                || payer == customer.id
                || payer.as_str().eq_ignore_ascii_case(&customer.code)
        })
        .collect();
    orders.sort_by(|a, b| b.order_date.cmp(&a.order_date).then_with(|| b.id.cmp(&a.id)));

    let open_so_backlog: Decimal = orders
        .iter()
        .filter(|o| is_open_sales_order_status(o.status))
        .map(sales_order_open_value)
        .sum::<Decimal>()
        .round_dp(2);

    let mut open_invoices: Vec<Value> = Vec::new();
    let mut open_ar = Decimal::ZERO;
    let mut seen_invoice_ids: BTreeSet<String> = BTreeSet::new();
    let today = Utc::now().date_naive();

    for inv in hooks.list_customer_ar_invoices(db, tenant, tenant_dir, &company, today) {
        let matches = inv.customer_id.eq_ignore_ascii_case(customer.id.as_str())
            || (!customer.code.is_empty()
                && inv.customer_id.eq_ignore_ascii_case(&customer.code))
            || inv.customer_name.eq_ignore_ascii_case(&customer.name);
        if !matches || !seen_invoice_ids.insert(inv.invoice_id.clone()) || inv.open_amount == Decimal::ZERO {
            continue;
        }
        open_ar += inv.open_amount;
        if inv.open_amount > Decimal::ZERO {
            open_invoices.push(json!({
                "invoice_id": inv.invoice_id,
                "date": inv.date,
                "due_date": inv.due_date,
                "subtotal": inv.subtotal.round_dp(2).to_string(),
                "tax_amount": inv.tax_amount.round_dp(2).to_string(),
                "grand_total": inv.grand_total.round_dp(2).to_string(),
                "open_amount": inv.open_amount.round_dp(2).to_string(),
                "status": inv.status,
                "days_past_due": inv.days_past_due,
                "customer_po": inv.customer_po,
            }));
        } else {
            open_invoices.push(json!({
                "invoice_id": inv.invoice_id,
                "date": inv.date,
                "due_date": inv.due_date,
                "subtotal": inv.subtotal.round_dp(2).to_string(),
                "tax_amount": inv.tax_amount.round_dp(2).to_string(),
                "grand_total": inv.grand_total.round_dp(2).to_string(),
                "open_amount": inv.open_amount.round_dp(2).to_string(),
                "status": inv.status,
                "days_past_due": 0,
                "customer_po": inv.customer_po,
                "kind": "credit_note",
            }));
        }
    }

    if let Ok(docs) = db.query_documents(&company, Some("invoice"), None) {
        for doc in docs {
            if seen_invoice_ids.contains(&doc.doc_id) {
                continue;
            }
            let st = doc.status.trim().to_ascii_lowercase();
            if matches!(st.as_str(), "paid" | "voided" | "cancelled" | "credited") {
                continue;
            }
            if !document_matches_customer(
                &doc,
                customer.id.as_str(),
                (!customer.code.is_empty()).then_some(customer.code.as_str()),
                Some(customer.name.as_str()),
            ) {
                continue;
            }
            if is_credit_note_doc(&doc) {
                let credit_amt = unapplied_credit_from_doc(&doc);
                if credit_amt <= Decimal::ZERO {
                    continue;
                }
                seen_invoice_ids.insert(doc.doc_id.clone());
                open_ar -= credit_amt;
                open_invoices.push(json!({
                    "invoice_id": doc.doc_id,
                    "date": doc.doc_date,
                    "due_date": doc.due_date,
                    "grand_total": (-credit_amt).round_dp(2).to_string(),
                    "open_amount": (-credit_amt).round_dp(2).to_string(),
                    "status": doc.status,
                    "currency": doc.currency,
                    "days_past_due": 0,
                    "kind": "credit_note",
                }));
                continue;
            }
            let bal = Decimal::from_str(doc.balance_str.trim()).unwrap_or(Decimal::ZERO);
            if bal <= Decimal::ZERO {
                continue;
            }
            seen_invoice_ids.insert(doc.doc_id.clone());
            open_ar += bal;
            let days_past_due = doc
                .due_date
                .as_deref()
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .map(|due| (today - due).num_days().max(0))
                .unwrap_or(0);
            open_invoices.push(json!({
                "invoice_id": doc.doc_id,
                "date": doc.doc_date,
                "due_date": doc.due_date,
                "grand_total": doc.total_str,
                "open_amount": bal.round_dp(2).to_string(),
                "status": doc.status,
                "currency": doc.currency,
                "days_past_due": days_past_due,
            }));
        }
    }

    open_ar = open_ar.round_dp(2);
    let total_exposure = (open_ar + open_so_backlog).round_dp(2);
    let utilization_pct = customer
        .credit_limit
        .filter(|lim| *lim > Decimal::ZERO)
        .map(|lim| {
            ((total_exposure.max(Decimal::ZERO) * Decimal::from(100)) / lim)
                .round_dp(1)
                .to_string()
        });
    let available_credit = customer
        .credit_limit
        .map(|lim| (lim - total_exposure).round_dp(2).to_string());

    let order_id_set: BTreeSet<String> = orders.iter().map(|o| o.id.clone()).collect();
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            ..Default::default()
        })
        .unwrap_or_default();

    let mut credit_history: Vec<Value> = events
        .into_iter()
        .filter(|ev| {
            matches!(
                ev.event_type.as_str(),
                "so.blocks_updated"
                    | "so.note_added"
                    | "so.note_updated"
                    | "so.note_resolved"
                    | "so.credit_released"
                    | "ar.receipt_posted"
                    | "books.invoice_recorded"
                    | "proposal.created"
                    | "proposal.approved"
                    | "proposal.executed"
            )
        })
        .filter(|ev| {
            if order_id_set.contains(&ev.aggregate_id)
                || ev.aggregate_id.eq_ignore_ascii_case(customer.id.as_str())
            {
                return true;
            }
            let p_so = ev
                .payload
                .get("sales_order_id")
                .and_then(Value::as_str)
                .or_else(|| {
                    ev.payload
                        .get("payload")
                        .and_then(|inner| inner.get("sales_order_id"))
                        .and_then(Value::as_str)
                });
            if p_so.is_some_and(|sid| order_id_set.contains(sid)) {
                return true;
            }
            let p_cust = ev
                .payload
                .get("customer_id")
                .and_then(Value::as_str)
                .or_else(|| {
                    ev.payload
                        .get("payload")
                        .and_then(|inner| inner.get("customer_id"))
                        .and_then(Value::as_str)
                });
            p_cust.is_some_and(|cid| {
                cid.eq_ignore_ascii_case(customer.id.as_str())
                    || (!customer.code.is_empty() && cid.eq_ignore_ascii_case(&customer.code))
            })
        })
        .map(|ev| {
            let summary = ev
                .payload
                .get("summary")
                .and_then(Value::as_str)
                .or_else(|| ev.payload.get("title").and_then(Value::as_str))
                .or_else(|| {
                    ev.payload
                        .get("note")
                        .and_then(|n| n.get("body"))
                        .and_then(Value::as_str)
                })
                .unwrap_or(ev.event_type.as_str())
                .to_string();
            json!({
                "event_id": ev.id.to_string(),
                "occurred_at": ev.occurred_at.to_rfc3339(),
                "event_type": ev.event_type,
                "actor_id": ev.actor_id,
                "aggregate_id": ev.aggregate_id,
                "summary": summary,
            })
        })
        .collect();
    credit_history.reverse();
    credit_history.truncate(50);

    let contacts = customer.contacts.clone();

    Ok(json!({
        "company": company.as_str(),
        "customer": customer,
        "contacts": contacts,
        "credit": {
            "limit": customer.credit_limit.map(|d| d.round_dp(2).to_string()),
            "credit_hold": customer.credit_hold,
            "open_ar": open_ar.to_string(),
            "open_so_backlog": open_so_backlog.to_string(),
            "total_exposure": total_exposure.to_string(),
            "utilization_pct": utilization_pct,
            "available_credit": available_credit,
        },
        "quotes": quotes,
        "orders": orders,
        "open_invoices": open_invoices,
        "credit_history": credit_history,
    }))
}
