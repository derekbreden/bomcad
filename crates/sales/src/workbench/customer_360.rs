//! B2B Customer 360 profile, credit utilization, quotes, orders, invoices, and audit history.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use bomcad_erp_core::{CustomerId, EventEnvelope, EventFilter, EventStore, Permission};
use bomcad_master::{QuoteEstimateRecord, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::workbench::{
    SalesWorkbenchHooks, WorkbenchCaller, WorkbenchError, WorkbenchResult, check_permission,
    document_matches_customer, is_credit_note_doc, is_open_sales_order_status, list_all_master,
    load_customer_for_order, resolve_company_code, resolved_payer_id, sales_order_open_value,
    unapplied_credit_from_doc,
};

/// Activity attached to a customer, order or invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Customer360AuditEvent {
    pub event_id: String,
    pub occurred_at: String,
    pub event_type: String,
    pub actor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_name: Option<String>,
    pub aggregate_id: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_date: Option<NaiveDate>,
}

fn is_uuid_like_str(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Resolves an audit `actor_id` to a display name from the supplied member map, caller profile,
/// or non-UUID fallback, returning `None` when `actor_id` is an unresolved UUID.
pub fn resolve_customer_360_actor_name(
    member_names: &BTreeMap<String, String>,
    caller: Option<&WorkbenchCaller<'_>>,
    actor_id: &str,
) -> Option<String> {
    let trimmed = actor_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(name) = member_names.get(trimmed) {
        let dn = name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if let Some(c) = caller
        && c.actor.id.trim() == trimmed
    {
        let dn = c.display_name.trim();
        if !dn.is_empty() && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if !is_uuid_like_str(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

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
    get_customer_360_with_members(
        db,
        tenant,
        tenant_dir,
        caller,
        customer_id_raw,
        company_opt,
        hooks,
        &BTreeMap::new(),
    )
}

/// Aggregates Customer 360 data while resolving audit trail `actor_id` values against
/// caller-supplied tenant member display names.
#[allow(clippy::too_many_arguments)]
pub fn get_customer_360_with_members(
    db: &Arc<TenantDb>,
    tenant: &str,
    tenant_dir: &Path,
    caller: &WorkbenchCaller<'_>,
    customer_id_raw: &str,
    company_opt: Option<&str>,
    hooks: &dyn SalesWorkbenchHooks,
    member_names: &BTreeMap<String, String>,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, company_opt)?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let cust_key = CustomerId::new(customer_id_raw);
    let customer = load_customer_for_order(db, &company, &cust_key)?.ok_or_else(|| {
        WorkbenchError::NotFound(format!("customer '{customer_id_raw}' not found"))
    })?;

    let mut quotes: Vec<QuoteEstimateRecord> =
        list_all_master::<QuoteEstimateRecord>(db, &company)?
            .into_iter()
            .filter(|q| {
                q.customer_id == customer.id
                    || q.customer_id.as_str().eq_ignore_ascii_case(&customer.code)
            })
            .collect();
    quotes.sort_by(|a, b| {
        b.quote_date
            .cmp(&a.quote_date)
            .then_with(|| b.id.cmp(&a.id))
    });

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
    orders.sort_by(|a, b| {
        b.order_date
            .cmp(&a.order_date)
            .then_with(|| b.id.cmp(&a.id))
    });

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
            || (!customer.code.is_empty() && inv.customer_id.eq_ignore_ascii_case(&customer.code))
            || inv.customer_name.eq_ignore_ascii_case(&customer.name);
        if !matches
            || !seen_invoice_ids.insert(inv.invoice_id.clone())
            || inv.open_amount == Decimal::ZERO
        {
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

    let credit_history = customer_activity(
        events,
        customer.id.as_str(),
        &customer.code,
        &order_id_set,
        member_names,
        Some(caller),
    );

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
        "quotes": crate::orders_service::quotes::quote_rows(db, &company, quotes, None)?,
        "orders": orders,
        "open_invoices": open_invoices,
        "credit_history": credit_history,
    }))
}

fn customer_activity(
    events: Vec<EventEnvelope>,
    customer_id: &str,
    code: &str,
    orders: &BTreeSet<String>,
    member_names: &BTreeMap<String, String>,
    caller: Option<&WorkbenchCaller<'_>>,
) -> Vec<Customer360AuditEvent> {
    let matches = |id: &str| {
        id.eq_ignore_ascii_case(customer_id) || (!code.is_empty() && id.eq_ignore_ascii_case(code))
    };
    let invoices: BTreeMap<_, _> = events
        .iter()
        .filter(|ev| ev.event_type == "books.invoice_recorded")
        .filter(|ev| ev.payload["customer_id"].as_str().is_some_and(matches))
        .map(|ev| {
            let day = ev.payload["date"]
                .as_str()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| ev.occurred_at.date_naive());
            (ev.aggregate_id.as_str(), day)
        })
        .collect();
    events
        .iter()
        .rev()
        .filter_map(|ev| {
            let id = ev.aggregate_id.as_str();
            let payload = &ev.payload;
            let event = ev.event_type.as_str();
            let invoice_date = match event {
                "ar.receipt_posted" | "books.invoice_recorded" => Some(*invoices.get(id)?),
                _ => None,
            };
            let detail = [
                payload.get("summary"),
                payload.get("title"),
                payload.pointer("/note/body"),
            ]
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .find(|text| !text.is_empty() && *text != event);
            let summary = match event {
                "books.invoice_recorded" => format!("Invoice {id} recorded"),
                "ar.receipt_posted" => format!("Payment received for invoice {id}"),
                "so.blocks_updated" | "so.note_added" | "so.note_updated" | "so.note_resolved"
                | "so.credit_released"
                    if orders.contains(id) || matches(id) =>
                {
                    let action = match event {
                        "so.blocks_updated" => "Holds updated",
                        "so.credit_released" => "Credit hold released",
                        "so.note_resolved" => "Note resolved",
                        "so.note_updated" => "Note updated",
                        _ => "Note added",
                    };
                    let label = if orders.contains(id) {
                        format!("{id} · {action}")
                    } else {
                        action.to_string()
                    };
                    detail.map_or_else(|| label.clone(), |text| format!("{label} · {text}"))
                }
                "proposal.created" | "proposal.approved" | "proposal.executed" => {
                    if !orders.contains(id)
                        && !matches(id)
                        && ![payload, &payload["payload"]].iter().any(|data| {
                            data["sales_order_id"]
                                .as_str()
                                .is_some_and(|id| orders.contains(id))
                                || data["customer_id"].as_str().is_some_and(matches)
                        })
                    {
                        return None;
                    }
                    let action = match event {
                        "proposal.approved" => "Request approved",
                        "proposal.executed" => "Request applied",
                        _ => "Approval requested",
                    };
                    format!("{action} · {}", detail.unwrap_or(id))
                }
                _ => return None,
            };
            Some(Customer360AuditEvent {
                event_id: ev.id.to_string(),
                occurred_at: ev.occurred_at.to_rfc3339(),
                event_type: ev.event_type.clone(),
                actor_name: resolve_customer_360_actor_name(member_names, caller, &ev.actor_id),
                actor_id: ev.actor_id.clone(),
                aggregate_id: ev.aggregate_id.clone(),
                summary,
                invoice_date,
            })
        })
        .take(50)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_identifies_the_document_and_keeps_payments_with_their_customer() {
        let event = |id: &str, kind: &str, data: Value| {
            EventEnvelope::new(
                bomcad_erp_core::CompanyCode::new("US01"),
                None,
                "Pat",
                "ledger",
                "ar",
                id,
                kind,
                data,
            )
        };
        let events = vec![
            event(
                "INV-44",
                "books.invoice_recorded",
                json!({"customer_id": "M44", "date":"2026-10-02"}),
            ),
            event(
                "INV-44",
                "ar.receipt_posted",
                json!({"settlement_id":"DEP-1"}),
            ),
            event(
                "SO-2",
                "so.note_updated",
                json!({"note": {"body":"Use the north entrance"}}),
            ),
            event(
                "P1",
                "proposal.approved",
                json!({"payload":{"sales_order_id":"SO-2"}}),
            ),
            event(
                "UNKNOWN",
                "so.note_added",
                json!({"note":{"body":"Different customer"}}),
            ),
            event("INV-99", "ar.receipt_posted", json!({})),
            event(
                "C44",
                "books.invoice_recorded",
                json!({"customer_id":"OTHER"}),
            ),
            event("C44", "ar.receipt_posted", json!({})),
        ];
        let rows = customer_activity(
            events,
            "C44",
            "M44",
            &BTreeSet::from(["SO-2".into()]),
            &BTreeMap::new(),
            None,
        );
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].summary, "Request approved · P1");
        assert_eq!(
            rows[1].summary,
            "SO-2 · Note updated · Use the north entrance"
        );
        assert_eq!(rows[2].summary, "Payment received for invoice INV-44");
        assert_eq!(rows[2].invoice_date.unwrap().to_string(), "2026-10-02");
        assert_eq!(rows[3].summary, "Invoice INV-44 recorded");
    }

    #[test]
    fn resolve_customer_360_actor_name_uses_member_map_and_hides_unresolved_uuids() {
        let mut members = BTreeMap::new();
        members.insert(
            "01944b5e-1111-7000-8000-000000000001".to_string(),
            "Shari Sales".to_string(),
        );

        assert_eq!(
            resolve_customer_360_actor_name(&members, None, "01944b5e-1111-7000-8000-000000000001"),
            Some("Shari Sales".to_string())
        );
        assert_eq!(
            resolve_customer_360_actor_name(&members, None, "01944b5e-1111-7000-8000-000000000099"),
            None
        );
        assert_eq!(
            resolve_customer_360_actor_name(&members, None, "Diane Accountant"),
            Some("Diane Accountant".to_string())
        );

        let resolved_ev = Customer360AuditEvent {
            event_id: "ev-1".to_string(),
            occurred_at: "2026-06-10T12:00:00Z".to_string(),
            event_type: "so.blocks_updated".to_string(),
            actor_id: "01944b5e-1111-7000-8000-000000000001".to_string(),
            actor_name: Some("Shari Sales".to_string()),
            aggregate_id: "SO-100".to_string(),
            summary: "Delivery block cleared".to_string(),
            invoice_date: None,
        };
        let resolved_json = serde_json::to_value(&resolved_ev).expect("serialize resolved event");
        assert_eq!(resolved_json["actor_name"], "Shari Sales");

        let unresolved_ev = Customer360AuditEvent {
            actor_name: None,
            ..resolved_ev
        };
        let unresolved_json =
            serde_json::to_value(&unresolved_ev).expect("serialize unresolved event");
        assert!(unresolved_json.get("actor_name").is_none());
    }
}
