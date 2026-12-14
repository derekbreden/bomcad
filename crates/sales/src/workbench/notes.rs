//! Sales order notes, cross-department escalations, and workarounds queue.

use std::collections::BTreeMap;

use bomcad_erp_core::{Currency, EventEnvelope, EventStore, Permission};
use bomcad_master::{
    CustomerRecord, MasterStore, SalesOrderNoteRecord, SalesOrderRecord, SalesOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::workbench::{
    SALES_WORKBENCH_WRITER_ID, WorkbenchCaller, WorkbenchError, WorkbenchResult, check_permission,
    deserialize_tri_state_opt_string, ensure_human_actor, list_all_master,
    load_sales_order_for_company, normalize_opt_text, resolve_company_code,
    sales_order_total_value,
};

pub(crate) fn normalize_escalation_department(raw: Option<String>) -> Option<String> {
    let cleaned = normalize_opt_text(raw)?;
    let normalized = match cleaned.to_ascii_lowercase().as_str() {
        "finance" | "accounting" | "credit" | "books" => "Finance".to_string(),
        "engineering" | "eng" | "cad" | "plm" => "Engineering".to_string(),
        "operations" | "ops" | "production" | "manufacturing" | "warehouse" => {
            "Operations".to_string()
        }
        "sales" | "commercial" | "crm" => "Sales".to_string(),
        "master data" | "master_data" | "master-data" | "masterdata" | "mdm" => {
            "Master Data".to_string()
        }
        "pricing" | "price" | "margin" | "pricing desk" => "Pricing".to_string(),
        "quality" | "qa" | "qc" => "Quality".to_string(),
        _ => cleaned,
    };
    Some(normalized)
}

fn normalize_note_status(raw: Option<String>) -> WorkbenchResult<String> {
    match normalize_opt_text(raw) {
        None => Ok("open".to_string()),
        Some(val) => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "open" | "in_progress" | "waiting_on_customer" | "resolved" => Ok(lower),
                "waiting" | "pending" => Ok("waiting_on_customer".to_string()),
                "closed" | "done" => Ok("resolved".to_string()),
                _ => Err(WorkbenchError::Validation(
                    "status must be 'open', 'in_progress', 'waiting_on_customer', or 'resolved'"
                        .into(),
                )),
            }
        }
    }
}

fn normalize_note_priority(raw: Option<String>) -> WorkbenchResult<Option<String>> {
    match normalize_opt_text(raw) {
        None => Ok(None),
        Some(val) => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "low" | "normal" | "high" | "critical" => Ok(Some(lower)),
                "medium" => Ok(Some("normal".to_string())),
                "urgent" | "blocker" => Ok(Some("critical".to_string())),
                _ => Err(WorkbenchError::Validation(
                    "priority must be 'low', 'normal', 'high', or 'critical'".into(),
                )),
            }
        }
    }
}

fn priority_sort_rank(priority: Option<&str>) -> u8 {
    match priority
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "critical" | "urgent" => 0,
        "high" => 1,
        "normal" | "medium" => 2,
        "low" => 3,
        _ => 4,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    pub body: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub linked_blocker_code: Option<String>,
    #[serde(default)]
    pub workaround_summary: Option<String>,
    #[serde(default)]
    pub proposal_id: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct PatchSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub assignee: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub priority: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub workaround_summary: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub linked_blocker_code: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub department: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub proposal_id: Option<Option<String>>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub resolved: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct ResolveSalesOrderNoteRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub resolved: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct SalesEscalationsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub include_closed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SalesEscalationQueueItem {
    pub note_id: String,
    pub sales_order_id: String,
    pub customer_id: String,
    pub customer_name: String,
    pub plant_id: String,
    pub order_status: String,
    pub order_total: String,
    pub currency: Currency,
    pub created_at: String,
    pub author: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    pub kind: String,
    pub body: String,
    pub resolved: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_blocker_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workaround_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NoteMutationOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

/// Appends a structured note, escalation ticket, or workaround entry to `order.notes`.
pub fn add_sales_order_note(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    req: AddSalesOrderNoteRequest,
) -> WorkbenchResult<NoteMutationOutcome> {
    ensure_human_actor(caller, "modify sales order blocks or notes")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::WriteDraft, &company, None)?;

    let note_body = req.body.trim();
    if note_body.is_empty() {
        return Err(WorkbenchError::Validation(
            "note body must not be empty".into(),
        ));
    }

    let kind = match normalize_opt_text(req.kind) {
        None => "note".to_string(),
        Some(raw) => {
            let lower = raw.to_ascii_lowercase();
            match lower.as_str() {
                "note" | "escalation" | "workaround" => lower,
                _ => {
                    return Err(WorkbenchError::Validation(
                        "kind must be 'note', 'escalation', or 'workaround'".into(),
                    ));
                }
            }
        }
    };
    let status = normalize_note_status(req.status)?;
    let resolved = status == "resolved";
    let priority = normalize_note_priority(req.priority)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&stored.data.plant_id),
    )?;

    let note_seq = db.next_sequence(&format!("NOTE-{}", company.as_str()))?;
    let note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: caller.display_label(),
        department: normalize_escalation_department(req.department),
        kind,
        body: note_body.to_string(),
        resolved,
        status,
        assignee: normalize_opt_text(req.assignee),
        priority,
        linked_blocker_code: normalize_opt_text(req.linked_blocker_code),
        workaround_summary: normalize_opt_text(req.workaround_summary),
        proposal_id: normalize_opt_text(req.proposal_id),
    };

    let mut updated = stored.data;
    updated.notes.push(note.clone());

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        so_id,
        "so.note_added",
        json!({
            "sales_order_id": &updated.id,
            "note": &note,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "so.note_added",
        "company": company.as_str(),
        "sales_order_id": &updated.id,
        "note_id": &note.id,
        "note_kind": &note.kind,
        "status": &note.status,
        "priority": &note.priority,
        "actor": &caller.actor.id,
    });

    Ok(NoteMutationOutcome {
        payload: json!({
            "note": &note,
            "order": &updated,
            "sales_order": &updated,
        }),
        events: vec![event],
    })
}

/// Updates status, assignment, priority, workaround summary, or body on an existing note.
pub fn patch_sales_order_note(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    note_id: &str,
    req: PatchSalesOrderNoteRequest,
) -> WorkbenchResult<NoteMutationOutcome> {
    ensure_human_actor(caller, "modify sales order blocks or notes")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::WriteDraft, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&stored.data.plant_id),
    )?;

    let validated_status = match req.status {
        Some(raw) => Some(normalize_note_status(Some(raw))?),
        None => None,
    };
    let validated_priority = match req.priority {
        None => None,
        Some(opt) => Some(normalize_note_priority(opt)?),
    };
    if let Some(ref b) = req.body
        && b.trim().is_empty()
    {
        return Err(WorkbenchError::Validation(
            "note body must not be empty".into(),
        ));
    }

    let mut updated = stored.data;
    let target = updated
        .notes
        .iter_mut()
        .find(|n| n.id == note_id)
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "note '{note_id}' not found on sales order '{so_id}'"
            ))
        })?;

    if let Some(st) = validated_status {
        target.status = st.clone();
        target.resolved = st == "resolved";
    }
    if let Some(res) = req.resolved {
        target.resolved = res;
        if res {
            target.status = "resolved".to_string();
        } else if target.status == "resolved" {
            target.status = "open".to_string();
        }
    }
    if let Some(assignee_opt) = req.assignee {
        target.assignee = normalize_opt_text(assignee_opt);
    }
    if let Some(prio_opt) = validated_priority {
        target.priority = prio_opt;
    }
    if let Some(ws_opt) = req.workaround_summary {
        target.workaround_summary = normalize_opt_text(ws_opt);
    }
    if let Some(code_opt) = req.linked_blocker_code {
        target.linked_blocker_code = normalize_opt_text(code_opt);
    }
    if let Some(dept_opt) = req.department {
        target.department = normalize_escalation_department(dept_opt);
    }
    if let Some(prop_opt) = req.proposal_id {
        target.proposal_id = normalize_opt_text(prop_opt);
    }
    if let Some(b) = req.body {
        target.body = b.trim().to_string();
    }

    let updated_note = target.clone();
    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        so_id,
        "so.note_updated",
        json!({
            "sales_order_id": &updated.id,
            "note": &updated_note,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "so.note_updated",
        "company": company.as_str(),
        "sales_order_id": &updated.id,
        "note_id": &updated_note.id,
        "status": &updated_note.status,
        "resolved": updated_note.resolved,
        "actor": &caller.actor.id,
    });

    Ok(NoteMutationOutcome {
        payload: json!({
            "note": &updated_note,
            "order": &updated,
            "sales_order": &updated,
        }),
        events: vec![event],
    })
}

/// Toggles or explicitly sets `resolved` and `status` on a sales order note.
pub fn resolve_sales_order_note(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    note_id: &str,
    req: ResolveSalesOrderNoteRequest,
) -> WorkbenchResult<NoteMutationOutcome> {
    ensure_human_actor(caller, "modify sales order blocks or notes")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::WriteDraft, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&stored.data.plant_id),
    )?;

    let mut updated = stored.data;
    let target = updated
        .notes
        .iter_mut()
        .find(|n| n.id == note_id)
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "note '{note_id}' not found on sales order '{so_id}'"
            ))
        })?;
    target.resolved = req.resolved.unwrap_or(!target.resolved);
    target.status = if target.resolved {
        "resolved".to_string()
    } else {
        "open".to_string()
    };
    let updated_note = target.clone();

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        so_id,
        "so.note_resolved",
        json!({
            "sales_order_id": &updated.id,
            "note_id": &updated_note.id,
            "resolved": updated_note.resolved,
            "status": &updated_note.status,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "so.note_resolved",
        "company": company.as_str(),
        "sales_order_id": &updated.id,
        "note_id": &updated_note.id,
        "resolved": updated_note.resolved,
        "status": &updated_note.status,
        "actor": &caller.actor.id,
    });

    Ok(NoteMutationOutcome {
        payload: json!({
            "note": &updated_note,
            "order": &updated,
            "sales_order": &updated,
        }),
        events: vec![event],
    })
}

/// Lists the cross-order sales escalations and workarounds queue sorted by unresolved state,
/// priority, and recency.
pub fn list_sales_escalations(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    query: SalesEscalationsQuery,
) -> WorkbenchResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    check_permission(caller.actor, Permission::ReadAll, &company, None)?;

    let orders = list_all_master::<SalesOrderRecord>(db, &company)?;
    let customers = list_all_master::<CustomerRecord>(db, &company)?;
    let cust_names: BTreeMap<String, String> = customers
        .into_iter()
        .map(|c| (c.id.as_str().to_string(), c.name))
        .collect();

    let dept_filter = normalize_escalation_department(query.department)
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s != "all");
    let status_filter = normalize_opt_text(query.status).map(|s| s.to_ascii_lowercase());
    let kind_filter = normalize_opt_text(query.kind).map(|s| s.to_ascii_lowercase());

    let mut items: Vec<SalesEscalationQueueItem> = Vec::new();
    let mut by_department: BTreeMap<String, usize> = BTreeMap::new();

    for order in &orders {
        if !query.include_closed
            && matches!(
                order.status,
                SalesOrderStatus::Closed | SalesOrderStatus::Cancelled
            )
        {
            continue;
        }
        if !caller
            .actor
            .can_access_scope(&company, Some(&order.plant_id))
        {
            continue;
        }
        let order_total = sales_order_total_value(order).round_dp(2).to_string();
        let cust_name = cust_names
            .get(order.customer_id.as_str())
            .cloned()
            .unwrap_or_else(|| order.customer_id.as_str().to_string());

        for note in &order.notes {
            let note_kind = note.kind.trim().to_ascii_lowercase();
            let is_ticket = note_kind == "escalation"
                || note_kind == "workaround"
                || note.linked_blocker_code.is_some()
                || note.proposal_id.is_some()
                || note.assignee.is_some()
                || note.priority.is_some();
            if let Some(ref kf) = kind_filter {
                if kf != "all" && note_kind != *kf {
                    continue;
                }
            } else if !is_ticket {
                continue;
            }

            let effective_status = if note.resolved {
                "resolved".to_string()
            } else if note.status.trim().is_empty() {
                "open".to_string()
            } else {
                note.status.trim().to_ascii_lowercase()
            };

            if let Some(ref sf) = status_filter {
                match sf.as_str() {
                    "unresolved" | "active" => {
                        if note.resolved || effective_status == "resolved" {
                            continue;
                        }
                    }
                    "all" => {}
                    other => {
                        if effective_status != other {
                            continue;
                        }
                    }
                }
            }

            let normalized_dept = normalize_escalation_department(note.department.clone());
            let dept_key = normalized_dept
                .clone()
                .unwrap_or_else(|| "Unassigned".to_string());
            if !note.resolved {
                *by_department.entry(dept_key.clone()).or_insert(0) += 1;
            }

            if let Some(ref df) = dept_filter
                && dept_key.to_ascii_lowercase() != *df
            {
                continue;
            }

            items.push(SalesEscalationQueueItem {
                note_id: note.id.clone(),
                sales_order_id: order.id.clone(),
                customer_id: order.customer_id.as_str().to_string(),
                customer_name: cust_name.clone(),
                plant_id: order.plant_id.as_str().to_string(),
                order_status: order.status.as_str().to_string(),
                order_total: order_total.clone(),
                currency: order.currency,
                created_at: note.created_at.clone(),
                author: note.author.clone(),
                department: normalized_dept,
                kind: note.kind.clone(),
                body: note.body.clone(),
                resolved: note.resolved,
                status: effective_status,
                assignee: note.assignee.clone(),
                priority: note.priority.clone(),
                linked_blocker_code: note.linked_blocker_code.clone(),
                workaround_summary: note.workaround_summary.clone(),
                proposal_id: note.proposal_id.clone(),
            });
        }
    }

    items.sort_by(|a, b| {
        a.resolved
            .cmp(&b.resolved)
            .then_with(|| {
                priority_sort_rank(a.priority.as_deref())
                    .cmp(&priority_sort_rank(b.priority.as_deref()))
            })
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });

    let open_count = items.iter().filter(|i| !i.resolved).count();
    Ok(json!({
        "company": company.as_str(),
        "total": items.len(),
        "open_count": open_count,
        "by_department": by_department,
        "escalations": items,
    }))
}
