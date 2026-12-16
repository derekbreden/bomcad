//! Sales order block updates, credit release RBAC, and commercial pricing approval staging.

use bomcad_configurator::deserialize_opt_decimal_flex;
use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{EventEnvelope, EventStore, Permission};
use bomcad_master::{MasterStore, SalesOrderNoteRecord};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::workbench::diagnostics::is_engineering_block_text;
use crate::workbench::notes::normalize_escalation_department;
use crate::workbench::{
    SALES_WORKBENCH_WRITER_ID, SalesProposalStageInput, SalesWorkbenchHooks, StagedProposalSummary,
    WorkbenchCaller, WorkbenchError, WorkbenchResult, check_permission,
    deserialize_tri_state_opt_string, ensure_human_actor, ensure_sales_order_editable,
    load_sales_order_for_company, normalize_opt_text, resolve_company_code,
};

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateSalesOrderBlocksRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub delivery_block: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub billing_block: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_tri_state_opt_string")]
    pub credit_status: Option<Option<String>>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub request_approval: bool,
}

#[derive(Debug, Clone)]
pub struct BlocksUpdateOutcome {
    pub accepted_for_approval: bool,
    pub payload: Value,
    pub events: Vec<Value>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct RequestPricingApprovalRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub line_no: Option<u32>,
    #[serde(default, alias = "part_id")]
    pub item_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub approved_margin_pct: Option<Decimal>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PricingApprovalOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

/// Applies direct block/credit updates for authorized Finance or Engineering actors, or stages
/// governed approval proposals (`202 Accepted`) when the caller lacks release authority or
/// explicitly requests approval routing.
pub fn update_sales_order_blocks(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    req: UpdateSalesOrderBlocksRequest,
    hooks: &dyn SalesWorkbenchHooks,
) -> WorkbenchResult<BlocksUpdateOutcome> {
    ensure_human_actor(caller, "modify sales order blocks or notes")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::WriteDraft, &company, None)?;

    if req.delivery_block.is_none() && req.billing_block.is_none() && req.credit_status.is_none() {
        return Err(WorkbenchError::Validation(
            "provide at least one of delivery_block, billing_block, or credit_status".into(),
        ));
    }

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&stored.data.plant_id),
    )?;
    ensure_sales_order_editable(&stored.data, "update blocks")?;

    let parsed_credit_status: Option<Option<String>> = match req.credit_status {
        None => None,
        Some(raw_opt) => match normalize_opt_text(raw_opt) {
            None => Some(None),
            Some(raw) => {
                let lower = raw.to_ascii_lowercase();
                match lower.as_str() {
                    "ok" | "blocked" | "released" => Some(Some(lower)),
                    _ => {
                        return Err(WorkbenchError::Validation(
                            "credit_status must be 'ok', 'blocked', or 'released'".into(),
                        ));
                    }
                }
            }
        },
    };
    let parsed_delivery_block: Option<Option<String>> = req.delivery_block.map(normalize_opt_text);
    let parsed_billing_block: Option<Option<String>> = req.billing_block.map(normalize_opt_text);

    let current_credit = stored
        .data
        .credit_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let was_credit_blocked = current_credit.is_some_and(|s| s.eq_ignore_ascii_case("blocked"));
    let was_credit_released = current_credit.is_some_and(|s| s.eq_ignore_ascii_case("released"));
    let requested_credit = parsed_credit_status.as_ref().and_then(|o| o.as_deref());
    let is_granting_credit_release = requested_credit == Some("released") && !was_credit_released;
    let is_clearing_credit = is_granting_credit_release
        || (was_credit_blocked
            && (matches!(requested_credit, Some("ok" | "released"))
                || matches!(parsed_credit_status, Some(None))));

    let live_billing_block = stored
        .data
        .billing_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let live_delivery_block = stored
        .data
        .delivery_block
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let is_clearing_billing =
        matches!(parsed_billing_block, Some(None)) && live_billing_block.is_some();
    let is_clearing_delivery =
        matches!(parsed_delivery_block, Some(None)) && live_delivery_block.is_some();

    // Classify Engineering vs Finance from the persisted delivery block when one is active.
    let is_eng_delivery_block = match live_delivery_block {
        Some(live) => is_engineering_block_text(live),
        None => req
            .department
            .as_deref()
            .is_some_and(|d| d.trim().eq_ignore_ascii_case("engineering")),
    };

    let has_finance_release_perm = caller.actor.has_permission(Permission::PostJournal)
        || caller.actor.has_permission(Permission::ManageFinanceMaster)
        || caller.actor.has_permission(Permission::Admin);
    let has_eng_release_perm = caller.actor.has_permission(Permission::ApproveEco);

    let has_live_finance_delivery_block =
        live_delivery_block.is_some_and(|live| !is_engineering_block_text(live));
    let has_live_eng_delivery_block = live_delivery_block.is_some_and(is_engineering_block_text);
    if !has_finance_release_perm {
        if has_live_finance_delivery_block
            && let Some(Some(ref new_del)) = parsed_delivery_block
            && live_delivery_block.is_some_and(|live| !live.eq_ignore_ascii_case(new_del))
        {
            return Err(WorkbenchError::Forbidden(
                "Cannot overwrite an active Finance delivery block without Finance authorization (Accountant or Admin)."
                    .into(),
            ));
        }
        if live_billing_block.is_some()
            && let Some(Some(ref new_bill)) = parsed_billing_block
            && live_billing_block.is_some_and(|live| !live.eq_ignore_ascii_case(new_bill))
        {
            return Err(WorkbenchError::Forbidden(
                "Cannot overwrite an active billing block without Finance authorization (Accountant or Admin)."
                    .into(),
            ));
        }
        if requested_credit.is_some_and(|c| c.eq_ignore_ascii_case("ok")) {
            return Err(WorkbenchError::Forbidden(
                "Cannot set credit_status to 'ok' without Finance authorization (Accountant or Admin). Request a governed credit release approval instead."
                    .into(),
            ));
        }
    }
    if !has_eng_release_perm
        && has_live_eng_delivery_block
        && let Some(Some(ref new_del)) = parsed_delivery_block
        && live_delivery_block.is_some_and(|live| !live.eq_ignore_ascii_case(new_del))
    {
        return Err(WorkbenchError::Forbidden(
            "Cannot overwrite an active Engineering delivery block without Engineering authorization (Engineer or Admin)."
                .into(),
        ));
    }

    let needs_finance_credit_approval =
        is_clearing_credit && (!has_finance_release_perm || req.request_approval);
    let needs_finance_billing_approval =
        is_clearing_billing && (!has_finance_release_perm || req.request_approval);
    let needs_eng_delivery_approval = is_clearing_delivery
        && is_eng_delivery_block
        && (!has_eng_release_perm || req.request_approval);
    let needs_finance_delivery_approval = is_clearing_delivery
        && !is_eng_delivery_block
        && (!has_finance_release_perm || req.request_approval);
    let needs_finance_approval = needs_finance_credit_approval
        || needs_finance_billing_approval
        || needs_finance_delivery_approval;
    let needs_eng_approval = needs_eng_delivery_approval;

    let reason_clean = normalize_opt_text(req.reason);

    if needs_finance_approval || needs_eng_approval {
        struct StagedBlockProposal {
            summary: StagedProposalSummary,
            department: &'static str,
            block_scope: &'static str,
            block_kind: &'static str,
        }

        let mut updated = stored.data;
        let note_seq = db.next_sequence(&format!("NOTE-{}", company.as_str()))?;
        let note_id = format!("NOTE-{note_seq:04}");

        let mut staged_entries: Vec<StagedBlockProposal> = Vec::new();
        let reason_text = reason_clean.clone().unwrap_or_else(|| {
            format!(
                "Release requested by {} for sales order {}",
                caller.display_label(),
                updated.id
            )
        });

        if needs_finance_credit_approval {
            let payload_val = json!({
                "sales_order_id": &updated.id,
                "customer_id": updated.customer_id.as_str(),
                "reason": &reason_text,
                "note_id": &note_id,
                "approved_credit_override": Value::Null,
                "clear_customer_credit_hold": false,
            });
            let rec = hooks.stage_proposal(
                db,
                caller.actor,
                SalesProposalStageInput {
                    area: WorkspaceArea::Books,
                    kind: "credit_release".to_string(),
                    company: company.clone(),
                    plant: Some(updated.plant_id.clone()),
                    title: format!("Credit release request for {}", updated.id),
                    summary: reason_text.clone(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: payload_val,
                    tenant_slug: tenant.to_string(),
                },
            )?;
            staged_entries.push(StagedBlockProposal {
                summary: rec,
                department: "Finance",
                block_scope: "finance",
                block_kind: "credit",
            });
        }

        if needs_eng_delivery_approval {
            let mut payload_val = json!({
                "sales_order_id": &updated.id,
                "block_kind": "delivery",
                "clear_delivery_block": true,
                "clear_billing_block": false,
                "reason": &reason_text,
                "note_id": &note_id,
                "department": "Engineering",
                "block_scope": "engineering",
            });
            if let Some(ref current_del_block) = updated.delivery_block
                && let Some(obj) = payload_val.as_object_mut()
            {
                obj.insert(
                    "delivery_block_code".to_string(),
                    Value::String(current_del_block.clone()),
                );
            }
            let rec = hooks.stage_proposal(
                db,
                caller.actor,
                SalesProposalStageInput {
                    area: WorkspaceArea::Operations,
                    kind: "block_release".to_string(),
                    company: company.clone(),
                    plant: Some(updated.plant_id.clone()),
                    title: format!("Block release request (delivery) for {}", updated.id),
                    summary: reason_text.clone(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: payload_val,
                    tenant_slug: tenant.to_string(),
                },
            )?;
            staged_entries.push(StagedBlockProposal {
                summary: rec,
                department: "Engineering",
                block_scope: "engineering",
                block_kind: "delivery",
            });
        }

        if needs_finance_billing_approval || needs_finance_delivery_approval {
            let clear_del = needs_finance_delivery_approval;
            let clear_bill = needs_finance_billing_approval;
            let block_kind = match (clear_del, clear_bill) {
                (true, true) => "both",
                (true, false) => "delivery",
                (false, true) => "billing",
                (false, false) => "billing",
            };
            let mut payload_val = json!({
                "sales_order_id": &updated.id,
                "block_kind": block_kind,
                "clear_delivery_block": clear_del,
                "clear_billing_block": clear_bill,
                "reason": &reason_text,
                "note_id": &note_id,
                "department": "Finance",
                "block_scope": "finance",
            });
            if clear_del
                && let Some(ref current_del_block) = updated.delivery_block
                && let Some(obj) = payload_val.as_object_mut()
            {
                obj.insert(
                    "delivery_block_code".to_string(),
                    Value::String(current_del_block.clone()),
                );
            }
            let rec = hooks.stage_proposal(
                db,
                caller.actor,
                SalesProposalStageInput {
                    area: WorkspaceArea::Books,
                    kind: "block_release".to_string(),
                    company: company.clone(),
                    plant: Some(updated.plant_id.clone()),
                    title: format!("Block release request ({block_kind}) for {}", updated.id),
                    summary: reason_text.clone(),
                    source: ProposalSource::Human,
                    required_roles: vec![],
                    payload: payload_val,
                    tenant_slug: tenant.to_string(),
                },
            )?;
            staged_entries.push(StagedBlockProposal {
                summary: rec,
                department: "Finance",
                block_scope: "finance",
                block_kind,
            });
        }

        let primary = staged_entries
            .first()
            .ok_or_else(|| {
                WorkbenchError::Internal("failed staging release approval proposal".into())
            })?
            .summary
            .clone();
        let proposal_ids: Vec<String> = staged_entries
            .iter()
            .map(|e| e.summary.id.clone())
            .collect();
        let staged_proposals_json: Vec<Value> = staged_entries
            .iter()
            .map(|e| {
                json!({
                    "proposal_id": &e.summary.id,
                    "id": &e.summary.id,
                    "area": &e.summary.area,
                    "kind": &e.summary.kind,
                    "department": e.department,
                    "block_scope": e.block_scope,
                    "block_kind": e.block_kind,
                    "status": &e.summary.status,
                    "proposal": &e.summary.proposal_json,
                })
            })
            .collect();

        let (target_dept, linked_code, msg) = if needs_eng_approval && needs_finance_approval {
            (
                "Engineering & Finance".to_string(),
                "ORDER_DELIVERY_BLOCK",
                "Routed to Engineering and Finance Approvals queues for independent sign-off",
            )
        } else if needs_eng_approval {
            (
                "Engineering".to_string(),
                "ORDER_DELIVERY_BLOCK",
                "Routed to Engineering Approvals queue for sign-off",
            )
        } else {
            (
                "Finance".to_string(),
                if needs_finance_credit_approval {
                    "CREDIT_LIMIT_EXCEEDED"
                } else if needs_finance_billing_approval {
                    "ORDER_BILLING_BLOCK"
                } else {
                    "ORDER_DELIVERY_BLOCK"
                },
                "Routed to Finance Approvals queue for sign-off",
            )
        };

        let staged_refs = staged_entries
            .iter()
            .map(|e| format!("{} ({})", e.summary.id, e.department))
            .collect::<Vec<_>>()
            .join(", ");

        let escalation_note = SalesOrderNoteRecord {
            id: note_id,
            created_at: Utc::now().to_rfc3339(),
            author: caller.display_label(),
            department: Some(target_dept.clone()),
            kind: "escalation".to_string(),
            body: format!(
                "Release request staged for {target_dept} approval ({staged_refs}) — {reason_text}"
            ),
            resolved: false,
            status: "open".to_string(),
            assignee: Some(format!("{target_dept} Approvals")),
            priority: Some("high".to_string()),
            linked_blocker_code: Some(linked_code.to_string()),
            workaround_summary: None,
            proposal_id: Some(primary.id.clone()),
        };
        updated.notes.push(escalation_note.clone());

        db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;

        let mut events = Vec::new();
        for entry in &staged_entries {
            let rec = &entry.summary;
            events.push(json!({
                "kind": "proposal.created",
                "proposal_id": &rec.id,
                "area": &rec.area,
                "proposal_kind": &rec.kind,
                "company": &rec.company,
                "status": &rec.status,
                "actor": &caller.actor.id,
            }));
        }
        events.push(json!({
            "kind": "so.note_added",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "note_id": &escalation_note.id,
            "note_kind": "escalation",
            "proposal_id": &primary.id,
            "actor": &caller.actor.id,
        }));

        return Ok(BlocksUpdateOutcome {
            accepted_for_approval: true,
            payload: json!({
                "staged_for_approval": true,
                "proposal_id": &primary.id,
                "proposal_ids": &proposal_ids,
                "staged_proposal_ids": &proposal_ids,
                "staged_proposals": staged_proposals_json,
                "proposal": &primary.proposal_json,
                "order": &updated,
                "sales_order": &updated,
                "audit_note": &escalation_note,
                "message": msg,
            }),
            events,
        });
    }

    let mut updated = stored.data;
    let mut change_parts: Vec<String> = Vec::new();
    let mut touched_finance = false;
    let mut touched_ops = false;

    if let Some(normalized) = parsed_delivery_block {
        match &normalized {
            Some(val) => change_parts.push(format!("Delivery block set to \"{val}\"")),
            None => change_parts.push("Delivery block cleared".to_string()),
        }
        updated.delivery_block = normalized;
        touched_ops = true;
    }

    if let Some(normalized) = parsed_billing_block {
        match &normalized {
            Some(val) => change_parts.push(format!("Billing block set to \"{val}\"")),
            None => change_parts.push("Billing block cleared".to_string()),
        }
        updated.billing_block = normalized;
        touched_finance = true;
    }

    if let Some(normalized) = parsed_credit_status {
        match &normalized {
            Some(val) => change_parts.push(format!("Credit status set to \"{val}\"")),
            None => change_parts.push("Credit status cleared".to_string()),
        }
        updated.credit_status = normalized;
        touched_finance = true;
    }

    let mut audit_body = change_parts.join("; ");
    if let Some(ref reason) = reason_clean {
        audit_body.push_str(" — ");
        audit_body.push_str(reason);
    }

    let department = normalize_escalation_department(req.department).or_else(|| {
        if touched_finance {
            Some("Finance".to_string())
        } else if touched_ops && is_eng_delivery_block {
            Some("Engineering".to_string())
        } else if touched_ops {
            Some("Operations".to_string())
        } else {
            Some("Sales".to_string())
        }
    });

    let note_seq = db.next_sequence(&format!("NOTE-{}", company.as_str()))?;
    let audit_note = SalesOrderNoteRecord {
        id: format!("NOTE-{note_seq:04}"),
        created_at: Utc::now().to_rfc3339(),
        author: caller.display_label(),
        department,
        kind: "note".to_string(),
        body: audit_body.clone(),
        resolved: false,
        status: "open".to_string(),
        assignee: None,
        priority: None,
        linked_blocker_code: None,
        workaround_summary: None,
        proposal_id: None,
    };
    updated.notes.push(audit_note.clone());

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        so_id,
        "so.blocks_updated",
        json!({
            "sales_order_id": &updated.id,
            "delivery_block": &updated.delivery_block,
            "billing_block": &updated.billing_block,
            "credit_status": &updated.credit_status,
            "summary": &audit_body,
        }),
    );
    db.append(&[ev])?;

    Ok(BlocksUpdateOutcome {
        accepted_for_approval: false,
        payload: json!({
            "staged_for_approval": false,
            "order": &updated,
            "sales_order": &updated,
            "audit_note": &audit_note,
        }),
        events: vec![json!({
            "kind": "so.blocks_updated",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "delivery_block": &updated.delivery_block,
            "billing_block": &updated.billing_block,
            "credit_status": &updated.credit_status,
            "actor": &caller.actor.id,
        })],
    })
}

/// Stages a commercial pricing margin-floor override proposal into Finance Approvals (`202 Accepted`)
/// and attaches an escalation note linking the proposal ID to the sales order.
pub fn request_pricing_approval(
    db: &TenantDb,
    tenant: &str,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    req: RequestPricingApprovalRequest,
    hooks: &dyn SalesWorkbenchHooks,
) -> WorkbenchResult<PricingApprovalOutcome> {
    ensure_human_actor(caller, "request commercial pricing approvals")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_permission(caller.actor, Permission::WriteDraft, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_permission(
        caller.actor,
        Permission::WriteDraft,
        &company,
        Some(&stored.data.plant_id),
    )?;
    ensure_sales_order_editable(&stored.data, "request pricing approval")?;

    let diagnostics = crate::workbench::diagnostics::evaluate_sales_order_diagnostics(
        db, company.as_str(), &stored.data,
    )?;
    let mut candidates = stored.data.lines.iter().filter(|line| {
        req.line_no.is_none_or(|n| line.line_no == n)
            && req.item_id.as_deref().is_none_or(|item| line.item_id.as_str().eq_ignore_ascii_case(item.trim()))
            && diagnostics.blockers.iter().any(|b| b.code == "BELOW_MARGIN_FLOOR" && b.line_no == Some(line.line_no))
    });
    let line = candidates.next().ok_or_else(|| WorkbenchError::Validation(
        "Reopen the order to check which line needs price approval.".into()
    ))?;
    if candidates.next().is_some() {
        return Err(WorkbenchError::Validation("Choose the line to approve.".into()));
    }
    let resolved_line_no = line.line_no;
    let resolved_item_id = line.item_id.as_str().to_string();
    let approved_unit_price = line.unit_price.normalize().to_string();
    let terms = stored.data.price_terms(line);

    let mut updated = stored.data;
    let note_seq = db.next_sequence(&format!("NOTE-{}", company.as_str()))?;
    let note_id = format!("NOTE-{note_seq:04}");

    let reason_text = normalize_opt_text(req.reason).unwrap_or_else(|| {
        format!("{} requested {} {} each for {} on {} line {}.",
            caller.display_label(), approved_unit_price, updated.currency.as_str(),
            resolved_item_id, updated.id, resolved_line_no)
    });

    let payload_val = json!({
        "sales_order_id": &updated.id,
        "customer_id": updated.customer_id.as_str(),
        "line_no": resolved_line_no,
        "item_id": &resolved_item_id,
        "approved_unit_price": &approved_unit_price,
        "terms": terms,
        "approved_margin_pct": req.approved_margin_pct,
        "reason": &reason_text,
        "note_id": &note_id,
    });

    let proposal = hooks.stage_proposal(
        db,
        caller.actor,
        SalesProposalStageInput {
            area: WorkspaceArea::Books,
            kind: "pricing_approval".to_string(),
            company: company.clone(),
            plant: Some(updated.plant_id.clone()),
            title: format!("{} · {} at {} {} each", updated.id, resolved_item_id, approved_unit_price, updated.currency.as_str()),
            summary: reason_text.clone(),
            source: ProposalSource::Human,
            required_roles: vec![],
            payload: payload_val,
            tenant_slug: tenant.to_string(),
        },
    )?;

    if let Some(existing) = updated.notes.iter().find(|note| note.proposal_id.as_ref() == Some(&proposal.id)) {
        return Ok(PricingApprovalOutcome {
            payload: json!({
                "staged_for_approval": true, "proposal_id": &proposal.id, "proposal": &proposal.proposal_json,
                "order": &updated, "sales_order": &updated, "audit_note": existing,
                "message": "This price already has an approval request."
            }),
            events: Vec::new(),
        });
    }
    let escalation_note = SalesOrderNoteRecord {
        id: note_id,
        created_at: Utc::now().to_rfc3339(),
        author: caller.display_label(),
        department: Some("Pricing".to_string()),
        kind: "escalation".to_string(),
        body: format!(
            "Pricing override staged for Finance approval ({}) — {}",
            proposal.id, reason_text
        ),
        resolved: false,
        status: "open".to_string(),
        assignee: Some("Finance Approvals".to_string()),
        priority: Some("high".to_string()),
        linked_blocker_code: Some("BELOW_MARGIN_FLOOR".to_string()),
        workaround_summary: None,
        proposal_id: Some(proposal.id.clone()),
    };
    updated.notes.push(escalation_note.clone());

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;

    Ok(PricingApprovalOutcome {
        payload: json!({
            "staged_for_approval": true,
            "proposal_id": &proposal.id,
            "proposal": &proposal.proposal_json,
            "order": &updated,
            "sales_order": &updated,
            "audit_note": &escalation_note,
            "message": "Routed to Finance Approvals queue for commercial pricing sign-off",
        }),
        events: vec![
            json!({
                "kind": "proposal.created",
                "proposal_id": &proposal.id,
                "area": &proposal.area,
                "proposal_kind": &proposal.kind,
                "company": &proposal.company,
                "status": &proposal.status,
                "actor": &caller.actor.id,
            }),
            json!({
                "kind": "so.note_added",
                "company": company.as_str(),
                "sales_order_id": &updated.id,
                "note_id": &escalation_note.id,
                "note_kind": "escalation",
                "proposal_id": &proposal.id,
                "actor": &caller.actor.id,
            }),
        ],
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use bomcad_erp_core::{Actor, CompanyCode, Currency, Role, Unit};
    use bomcad_master::{SalesOrderRecord, SalesOrderStatus};
    use chrono::NaiveDate;

    use super::*;
    use crate::workbench::diagnostics::evaluate_sales_order_diagnostics;
    use crate::workbench::{BooksCustomerInvoiceRow, UpsertPriceListRequest, upsert_price_list};

    struct RecordingHooks {
        staged: Mutex<Vec<SalesProposalStageInput>>,
    }

    impl RecordingHooks {
        fn new() -> Self {
            Self {
                staged: Mutex::new(Vec::new()),
            }
        }

        fn take_staged(&self) -> Vec<SalesProposalStageInput> {
            self.staged.lock().expect("lock staged").clone()
        }
    }

    impl SalesWorkbenchHooks for RecordingHooks {
        fn stage_proposal(
            &self,
            _db: &TenantDb,
            _actor: &Actor,
            input: SalesProposalStageInput,
        ) -> WorkbenchResult<StagedProposalSummary> {
            let mut guard = self.staged.lock().expect("lock staged");
            let idx = guard.len() + 1;
            let id = format!("PROP-TEST-{idx}");
            let area = input.area.as_str().to_string();
            let kind = input.kind.clone();
            let company = input.company.as_str().to_string();
            let proposal_json = json!({
                "id": &id,
                "area": &area,
                "kind": &kind,
                "payload": &input.payload,
            });
            guard.push(input);
            Ok(StagedProposalSummary {
                id,
                area,
                kind,
                company,
                status: "pending".to_string(),
                proposal_json,
                verification_json: Value::Null,
                deep_link_json: Value::Null,
            })
        }

        fn list_customer_ar_invoices(
            &self,
            _db: &Arc<TenantDb>,
            _tenant_slug: &str,
            _tenant_dir: &Path,
            _company: &CompanyCode,
            _as_of: NaiveDate,
        ) -> Vec<BooksCustomerInvoiceRow> {
            Vec::new()
        }
    }

    struct NoopHooks;

    impl SalesWorkbenchHooks for NoopHooks {
        fn stage_proposal(
            &self,
            _db: &TenantDb,
            _actor: &Actor,
            input: SalesProposalStageInput,
        ) -> WorkbenchResult<StagedProposalSummary> {
            Ok(StagedProposalSummary {
                id: "PROP-TEST-1".to_string(),
                area: "books".to_string(),
                kind: input.kind,
                company: input.company.as_str().to_string(),
                status: "pending".to_string(),
                proposal_json: json!({ "id": "PROP-TEST-1" }),
                verification_json: Value::Null,
                deep_link_json: Value::Null,
            })
        }

        fn list_customer_ar_invoices(
            &self,
            _db: &Arc<TenantDb>,
            _tenant_slug: &str,
            _tenant_dir: &Path,
            _company: &CompanyCode,
            _as_of: NaiveDate,
        ) -> Vec<BooksCustomerInvoiceRow> {
            Vec::new()
        }
    }

    #[test]
    fn terminal_orders_reject_block_updates_and_pricing_override_requests() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-1");
        let caller = WorkbenchCaller {
            actor: &admin,
            display_name: "Admin",
            is_agent: false,
        };
        let hooks = NoopHooks;

        for status in [
            SalesOrderStatus::Cancelled,
            SalesOrderStatus::Closed,
            SalesOrderStatus::Shipped,
            SalesOrderStatus::Invoiced,
        ] {
            let so_id = format!("SO-BLK-TERM-{}", status.as_str());
            let so: SalesOrderRecord = serde_json::from_value(json!({
                "id": so_id,
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-1",
                "order_date": "2026-06-10",
                "requested_date": "2026-06-25",
                "currency": Currency::USD,
                "status": status,
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve",
                    "qty_ordered": "5",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "100.00"
                }]
            }))
            .expect("sales order");
            db.with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::create(tx, &so)?;
                Ok(())
            })
            .expect("seed order");

            let blk_err = update_sales_order_blocks(
                &db,
                "test-tenant",
                &caller,
                &so_id,
                UpdateSalesOrderBlocksRequest {
                    company: Some("US01".to_string()),
                    delivery_block: Some(Some("manual_hold".to_string())),
                    billing_block: None,
                    credit_status: None,
                    reason: None,
                    department: None,
                    request_approval: false,
                },
                &hooks,
            )
            .expect_err("terminal order rejects block update");
            assert!(
                matches!(blk_err, WorkbenchError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected block error for {status:?}: {blk_err:?}"
            );

            let prc_err = request_pricing_approval(
                &db,
                "test-tenant",
                &caller,
                &so_id,
                RequestPricingApprovalRequest {
                    company: Some("US01".to_string()),
                    line_no: Some(1),
                    item_id: None,
                    approved_margin_pct: Some(Decimal::from(10)),
                    reason: Some("Override".to_string()),
                },
                &hooks,
            )
            .expect_err("terminal order rejects pricing override");
            assert!(
                matches!(prc_err, WorkbenchError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected pricing error for {status:?}: {prc_err:?}"
            );
        }
    }

    fn seed_order_with_blocks(
        db: &TenantDb,
        so_id: &str,
        delivery_block: Option<&str>,
        credit_status: Option<&str>,
    ) {
        let so: SalesOrderRecord = serde_json::from_value(json!({
            "id": so_id,
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": delivery_block,
            "credit_status": credit_status,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-A",
                "description": "Valve",
                "qty_ordered": "5",
                "qty_shipped": "0",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &so)?;
            Ok(())
        })
        .expect("seed order");
    }

    fn actor_with_role(id: &str, role: Role) -> Actor {
        Actor {
            id: id.to_string(),
            display_name: id.to_string(),
            roles: vec![role],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        }
    }

    #[test]
    fn non_engineer_cannot_overwrite_engineering_delivery_block_while_engineer_can() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        seed_order_with_blocks(&db, "SO-ENG-BLK-1", Some("02 - Engineering Hold"), None);
        let hooks = NoopHooks;

        let rep = actor_with_role("shari", Role::SalesRep);
        let accountant = actor_with_role("diane", Role::Accountant);
        let engineer = actor_with_role("elena", Role::Engineer);

        for unauthorized in [&rep, &accountant] {
            let caller = WorkbenchCaller {
                actor: unauthorized,
                display_name: &unauthorized.display_name,
                is_agent: false,
            };
            let err = update_sales_order_blocks(
                &db,
                "test-tenant",
                &caller,
                "SO-ENG-BLK-1",
                UpdateSalesOrderBlocksRequest {
                    company: Some("US01".to_string()),
                    delivery_block: Some(Some("General Delay".to_string())),
                    billing_block: None,
                    credit_status: None,
                    reason: Some("Attempt overwrite".to_string()),
                    department: None,
                    request_approval: false,
                },
                &hooks,
            )
            .expect_err("non-engineer cannot overwrite engineering delivery block");
            assert!(
                matches!(err, WorkbenchError::Forbidden(ref m) if m.contains("Engineering")),
                "expected Engineering Forbidden for {}, got {err:?}",
                unauthorized.id
            );
        }

        let eng_caller = WorkbenchCaller {
            actor: &engineer,
            display_name: "Elena Engineer",
            is_agent: false,
        };
        let eng_ok = update_sales_order_blocks(
            &db,
            "test-tenant",
            &eng_caller,
            "SO-ENG-BLK-1",
            UpdateSalesOrderBlocksRequest {
                company: Some("US01".to_string()),
                delivery_block: Some(Some("02 - ECO-44 Pending".to_string())),
                billing_block: None,
                credit_status: None,
                reason: Some("Updated ECO reference".to_string()),
                department: Some("Engineering".to_string()),
                request_approval: false,
            },
            &hooks,
        )
        .expect("engineer can update engineering delivery block");
        assert!(!eng_ok.accepted_for_approval);
        assert_eq!(
            eng_ok.payload["order"]["delivery_block"],
            "02 - ECO-44 Pending"
        );
    }

    #[test]
    fn non_finance_cannot_set_credit_status_ok_while_accountant_and_admin_can() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        seed_order_with_blocks(&db, "SO-CRED-OK-NONE", None, None);
        seed_order_with_blocks(&db, "SO-CRED-OK-BLK", None, Some("blocked"));
        let hooks = NoopHooks;

        let rep = actor_with_role("shari", Role::SalesRep);
        let rep_caller = WorkbenchCaller {
            actor: &rep,
            display_name: "Shari Sales",
            is_agent: false,
        };

        for (so_id, raw_credit) in [("SO-CRED-OK-NONE", "ok"), ("SO-CRED-OK-BLK", "OK")] {
            let err = update_sales_order_blocks(
                &db,
                "test-tenant",
                &rep_caller,
                so_id,
                UpdateSalesOrderBlocksRequest {
                    company: Some("US01".to_string()),
                    delivery_block: None,
                    billing_block: None,
                    credit_status: Some(Some(raw_credit.to_string())),
                    reason: Some("Bypass credit check".to_string()),
                    department: None,
                    request_approval: false,
                },
                &hooks,
            )
            .expect_err("sales rep cannot directly set credit_status ok");
            assert!(
                matches!(err, WorkbenchError::Forbidden(ref m) if m.contains("credit_status")),
                "expected Forbidden for {so_id}, got {err:?}"
            );
        }

        let accountant = actor_with_role("diane", Role::Accountant);
        let acct_caller = WorkbenchCaller {
            actor: &accountant,
            display_name: "Diane Accountant",
            is_agent: false,
        };
        let acct_ok = update_sales_order_blocks(
            &db,
            "test-tenant",
            &acct_caller,
            "SO-CRED-OK-NONE",
            UpdateSalesOrderBlocksRequest {
                company: Some("US01".to_string()),
                delivery_block: None,
                billing_block: None,
                credit_status: Some(Some("OK".to_string())),
                reason: Some("Credit verified".to_string()),
                department: Some("Finance".to_string()),
                request_approval: false,
            },
            &hooks,
        )
        .expect("accountant can set credit_status ok");
        assert!(!acct_ok.accepted_for_approval);
        assert_eq!(acct_ok.payload["order"]["credit_status"], "ok");

        let admin = Actor::system_admin("admin-1");
        let admin_caller = WorkbenchCaller {
            actor: &admin,
            display_name: "Admin",
            is_agent: false,
        };
        let admin_ok = update_sales_order_blocks(
            &db,
            "test-tenant",
            &admin_caller,
            "SO-CRED-OK-BLK",
            UpdateSalesOrderBlocksRequest {
                company: Some("US01".to_string()),
                delivery_block: None,
                billing_block: None,
                credit_status: Some(Some("ok".to_string())),
                reason: Some("Admin credit clearance".to_string()),
                department: Some("Finance".to_string()),
                request_approval: false,
            },
            &hooks,
        )
        .expect("admin can set credit_status ok");
        assert!(!admin_ok.accepted_for_approval);
        assert_eq!(admin_ok.payload["order"]["credit_status"], "ok");
    }

    #[test]
    fn per_line_pricing_approval_scopes_to_line_and_minimum_unit_price() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-1");
        let admin_caller = WorkbenchCaller {
            actor: &admin,
            display_name: "Admin",
            is_agent: false,
        };
        let rep = actor_with_role("shari", Role::SalesRep);
        let rep_caller = WorkbenchCaller {
            actor: &rep,
            display_name: "Shari Sales",
            is_agent: false,
        };

        upsert_price_list(
            &db,
            &admin_caller,
            UpsertPriceListRequest {
                company: Some("US01".to_string()),
                id: "PL-FLOOR".to_string(),
                name: "Standard Floor".to_string(),
                currency: Some("USD".to_string()),
                valid_from: None,
                valid_to: None,
                entries: json!([
                    { "part_id": "PART-A", "base_unit_price": "100.00", "max_discount_pct": "10" },
                    { "part_id": "PART-B", "base_unit_price": "100.00", "max_discount_pct": "10" }
                ]),
                discount_rules: Vec::new(),
            },
        )
        .expect("seed price list");

        let mut so: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-PRC-LINE-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "lines": [
                {
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve A",
                    "qty_ordered": "5",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "80.00"
                },
                {
                    "line_no": 2,
                    "item_id": "PART-B",
                    "description": "Valve B",
                    "qty_ordered": "5",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "75.00"
                }
            ]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &so)?;
            Ok(())
        })
        .expect("seed order");

        let hooks = RecordingHooks::new();
        let staged = request_pricing_approval(
            &db,
            "test-tenant",
            &rep_caller,
            "SO-PRC-LINE-1",
            RequestPricingApprovalRequest {
                company: Some("US01".to_string()),
                line_no: Some(1),
                item_id: None,
                approved_margin_pct: Some(Decimal::from(12)),
                reason: Some("Strategic discount on line 1".to_string()),
            },
            &hooks,
        )
        .expect("stage pricing approval");
        assert_eq!(staged.payload["staged_for_approval"], true);

        let recorded = hooks.take_staged();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].payload["line_no"], 1);
        assert_eq!(recorded[0].payload["item_id"], "PART-A");
        assert_eq!(recorded[0].payload["approved_unit_price"], "80");

        let approved_ev = EventEnvelope::new(
            CompanyCode::new("US01"),
            Some(so.plant_id.clone()),
            "diane",
            "proposal-bus",
            "so",
            "SO-PRC-LINE-1",
            "so.pricing_approved",
            json!({
                "sales_order_id": "SO-PRC-LINE-1",
                "line_no": 1,
                "item_id": "PART-A",
                "approved_unit_price": "80",
                "terms": so.price_terms(&so.lines[0]),
                "approved_margin_pct": "12",
            }),
        );
        db.append(&[approved_ev]).expect("append pricing approval");

        let diag = evaluate_sales_order_diagnostics(&db, "US01", &so).expect("diag at $80");
        assert!(
            diag.blockers.iter().any(|b| {
                b.code == "PRICING_OVERRIDE_APPROVED" && b.title.contains("line 1 (PART-A)")
            }),
            "line 1 at $80 should clear under approval: {:?}",
            diag.blockers
        );
        assert!(
            !diag.blockers.iter().any(|b| {
                b.code == "BELOW_MARGIN_FLOOR" && b.title.starts_with("Line 1 (")
            }),
            "line 1 at $80 should not raise BELOW_MARGIN_FLOOR"
        );
        assert!(
            diag.blockers.iter().any(|b| {
                b.code == "BELOW_MARGIN_FLOOR" && b.title.starts_with("Line 2 (PART-B)")
            }),
            "line 2 below floor remains blocked on same order: {:?}",
            diag.blockers
        );

        so.lines[0].unit_price = Decimal::from(70);
        let diag_discounted =
            evaluate_sales_order_diagnostics(&db, "US01", &so).expect("diag at $70");
        assert!(
            diag_discounted.blockers.iter().any(|b| {
                b.code == "BELOW_MARGIN_FLOOR" && b.title.starts_with("Line 1 (PART-A)")
            }),
            "line 1 discounted below approved $80 must re-block: {:?}",
            diag_discounted.blockers
        );
    }

    #[test]
    fn dual_hold_engineering_delivery_and_finance_billing_stages_two_independent_proposals() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let so: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-DUAL-HOLD-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-1",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "02 - Engineering Hold",
            "billing_block": "01 - Finance Billing Hold",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-A",
                "description": "Valve",
                "qty_ordered": "5",
                "qty_shipped": "0",
                "unit": Unit::Ea,
                "unit_price": "100.00"
            }]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &so)?;
            Ok(())
        })
        .expect("seed dual-hold order");

        let rep = actor_with_role("shari", Role::SalesRep);
        let rep_caller = WorkbenchCaller {
            actor: &rep,
            display_name: "Shari Sales",
            is_agent: false,
        };
        let hooks = RecordingHooks::new();

        let outcome = update_sales_order_blocks(
            &db,
            "test-tenant",
            &rep_caller,
            "SO-DUAL-HOLD-1",
            UpdateSalesOrderBlocksRequest {
                company: Some("US01".to_string()),
                delivery_block: Some(None),
                billing_block: Some(None),
                credit_status: None,
                reason: Some("Ready for release sign-off".to_string()),
                department: None,
                request_approval: false,
            },
            &hooks,
        )
        .expect("dual-hold release stages two proposals");
        assert!(outcome.accepted_for_approval);

        let recorded = hooks.take_staged();
        assert_eq!(recorded.len(), 2, "expected two separate proposals");

        assert_eq!(recorded[0].area, WorkspaceArea::Operations);
        assert_eq!(recorded[0].kind, "block_release");
        assert_eq!(recorded[0].payload["block_kind"], "delivery");
        assert_eq!(recorded[0].payload["block_scope"], "engineering");
        assert_eq!(recorded[0].payload["clear_delivery_block"], true);
        assert_eq!(recorded[0].payload["clear_billing_block"], false);
        assert_eq!(
            recorded[0].payload["delivery_block_code"],
            "02 - Engineering Hold"
        );

        assert_eq!(recorded[1].area, WorkspaceArea::Books);
        assert_eq!(recorded[1].kind, "block_release");
        assert_eq!(recorded[1].payload["block_kind"], "billing");
        assert_eq!(recorded[1].payload["block_scope"], "finance");
        assert_eq!(recorded[1].payload["clear_delivery_block"], false);
        assert_eq!(recorded[1].payload["clear_billing_block"], true);

        assert_eq!(outcome.payload["proposal_id"], "PROP-TEST-1");
        assert_eq!(
            outcome.payload["staged_proposal_ids"],
            json!(["PROP-TEST-1", "PROP-TEST-2"])
        );
        assert_eq!(
            outcome.payload["proposal_ids"],
            json!(["PROP-TEST-1", "PROP-TEST-2"])
        );
        let staged_list = outcome.payload["staged_proposals"]
            .as_array()
            .expect("staged_proposals array");
        assert_eq!(staged_list.len(), 2);
        assert_eq!(staged_list[0]["department"], "Engineering");
        assert_eq!(staged_list[0]["area"], "operations");
        assert_eq!(staged_list[1]["department"], "Finance");
        assert_eq!(staged_list[1]["area"], "books");

        let note_body = outcome.payload["audit_note"]["body"]
            .as_str()
            .expect("audit note body");
        assert!(note_body.contains("PROP-TEST-1"), "{note_body}");
        assert!(note_body.contains("PROP-TEST-2"), "{note_body}");
        assert!(note_body.contains("Engineering"), "{note_body}");
        assert!(note_body.contains("Finance"), "{note_body}");
    }
}
