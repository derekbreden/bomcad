//! ECO listing, creation, detail aggregation, patching, sales-order linking,
//! special-order impact, checklist updates, and threaded comments.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_cad_bridge::service::{CompanyOnlyQuery, bump_revision_label};
use bomcad_erp_core::{
    Authorizer, CompanyCode, EventEnvelope, EventFilter, EventStore, PartId, Permission, Revision,
    WbsId,
};
use bomcad_ledger::inventory_service::{
    company_currency, enforce_read, enforce_write, enforce_write_any, list_all_master,
    resolve_company_code,
};
use bomcad_master::{
    BomLineRecord, BomRecord, EcoBomChangeRecord, EcoRecord, EcoRoutingChangeRecord, ItemRecord,
    MasterStore, SalesOrderRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::{EcoCommentRow, EcoSignoffRow, EcoWorkflowRow, TenantDb};
use bomcad_procure::PoStatus;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::impact::compute_special_order_eco_impact;
use bomcad_master::eco_workflows::{
    EcoWorkflowStage, capture_eco_workflow_snapshot, load_all_eco_workflow_snapshots,
    parse_workflow_stages, serialize_eco_workflow,
};

use super::governance::{
    actor_matches_stage_roles, compute_eco_sla_status, enforce_eco_separation_of_duties,
    enrich_eco_json_with_sla, ensure_overdue_ccb_stage_escalation,
    evaluate_checklist_linked_fit_rule_gates, evaluate_eco_fit_rule_gates,
    evaluate_workflow_approval_progress, merge_fit_gate_failures, resolve_active_workflow_for_eco,
    resolve_live_workflow_for_eco, stage_approved_actor_count, supersede_approved_signoffs,
    validate_eco_after_file_id,
};
use super::{
    ECM_WRITER_ID, EcmCaller, EcmOutcome, EcmServiceError, EcmServiceResult,
    apply_eco_bom_changes_to_lines, build_revision_bom_lines, enforce_ccb_human_actor,
    enforce_eco_so_link_write, extract_at_mentions, find_company_eco, hydrate_open_purchase_orders,
    load_company_ecos, parse_opt_naive_date, parse_process_kind, select_active_bom_for_eco,
    serialize_eco_checklist_item, serialize_eco_comment, serialize_eco_signoff,
    validate_eco_bom_changes, validate_eco_routing_changes,
};

pub const PERMS_ECO_EDIT: &[Permission] = &[Permission::EditEngineeringMaster, Permission::Admin];

pub const PERMS_ECO_CHECKLIST_WRITE: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::ManageQuality,
    Permission::Admin,
];

pub const PERMS_SPECIAL_ORDER_REQUEST: &[Permission] = &[
    Permission::WriteSales,
    Permission::ConfigureQuote,
    Permission::EditEngineeringMaster,
    Permission::Admin,
];

#[derive(Debug, Default, Deserialize)]
pub struct ListEcosQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    pub part_id: String,
    pub from_rev: String,
    pub to_rev: String,
    pub title: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub process_kind: Option<String>,
    #[serde(default)]
    pub before_file_id: Option<String>,
    #[serde(default)]
    pub after_file_id: Option<String>,
    #[serde(default)]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub bom_changes: Vec<EcoBomChangeRecord>,
    #[serde(default)]
    pub routing_changes: Vec<EcoRoutingChangeRecord>,
    #[serde(default)]
    pub effective_date: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub source_ncr_id: Option<String>,
    #[serde(default)]
    pub source_capa_id: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub external_issue_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateSpecialOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub part_id: String,
    #[serde(default)]
    pub from_rev: Option<String>,
    #[serde(default)]
    pub to_rev: Option<String>,
    pub title: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default, alias = "cad_file_id")]
    pub before_file_id: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub from_rev: Option<String>,
    #[serde(default)]
    pub to_rev: Option<String>,
    #[serde(default)]
    pub process_kind: Option<String>,
    #[serde(default)]
    pub before_file_id: Option<String>,
    #[serde(default)]
    pub after_file_id: Option<String>,
    #[serde(default)]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub bom_changes: Option<Vec<EcoBomChangeRecord>>,
    #[serde(default)]
    pub routing_changes: Option<Vec<EcoRoutingChangeRecord>>,
    #[serde(default)]
    pub effective_date: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub lane: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub external_issue_key: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LinkEcoSalesOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub sales_order_id: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub customer_notified: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct PatchEcoChecklistItemRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub completed: bool,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PostEcoCommentRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub body: String,
}

/// Lists company ECOs enriched with active CCB stage SLA status and overdue escalation IDs.
pub fn list_ecos(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    query: &ListEcosQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let lane_filter = query
        .lane
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ecos_raw: Vec<EcoRecord> = load_company_ecos(db, &company)?
        .into_iter()
        .filter(|e| status_filter.is_none_or(|st| e.status.eq_ignore_ascii_case(st)))
        .filter(|e| {
            lane_filter
                .is_none_or(|ln| e.lane.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(ln)))
        })
        .collect();

    let snapshots = load_all_eco_workflow_snapshots(db, &company)?;
    let live_workflows: BTreeMap<String, EcoWorkflowRow> = db
        .list_eco_workflows(&company, None)?
        .into_iter()
        .map(|w| (w.workflow_id.clone(), w))
        .collect();
    let submitted_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        event_type: Some("eco.submitted".to_string()),
        ..Default::default()
    })?;
    let mut submitted_at_by_eco: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for ev in submitted_events {
        let entry = submitted_at_by_eco
            .entry(ev.aggregate_id.clone())
            .or_insert(ev.occurred_at);
        if ev.occurred_at > *entry {
            *entry = ev.occurred_at;
        }
    }

    let now_utc = Utc::now();
    let mut ecos: Vec<Value> = Vec::with_capacity(ecos_raw.len());
    for eco in &ecos_raw {
        let wf_opt = snapshots
            .get(&eco.eco_id)
            .filter(|snap| {
                eco.workflow_id
                    .as_deref()
                    .is_none_or(|wid| wid == snap.workflow_id)
            })
            .or_else(|| {
                eco.workflow_id
                    .as_deref()
                    .and_then(|wid| live_workflows.get(wid))
            });
        let signoffs = if eco.status.eq_ignore_ascii_case("in_review") {
            db.list_eco_signoffs(&company, &eco.eco_id)?
        } else {
            Vec::new()
        };
        let mut sla = compute_eco_sla_status(
            eco,
            wf_opt,
            &signoffs,
            submitted_at_by_eco.get(&eco.eco_id).copied(),
            now_utc,
        );
        if sla.is_overdue {
            sla.escalation_id =
                ensure_overdue_ccb_stage_escalation(db, &company, eco, wf_opt, &sla, now_utc)?;
        }
        ecos.push(enrich_eco_json_with_sla(eco, &sla));
    }

    Ok(EcmOutcome::ok(json!({
        "company": company.as_str(),
        "ecos": ecos,
    })))
}

fn trim_opt(opt: Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Creates a new draft ECO, capturing an immutable workflow snapshot when a workflow is attached.
pub fn create_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    req: CreateEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_ECO_EDIT)?;
    create_eco_inner(db, caller, company, req)
}

/// Creates a draft special-order ECO request in the `special_order_fast_track` lane with empty redlines.
pub fn create_special_order_request(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    req: CreateSpecialOrderRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_SPECIAL_ORDER_REQUEST)?;

    let _ = req.lane;
    let from_rev = trim_opt(req.from_rev).unwrap_or_else(|| "A".to_string());
    let to_rev = trim_opt(req.to_rev).unwrap_or_else(|| bump_revision_label(Some(&from_rev)));
    let reason = match (trim_opt(req.reason), trim_opt(req.notes)) {
        (Some(r), Some(n)) if !r.eq_ignore_ascii_case(&n) => Some(format!("{r}\n\n{n}")),
        (Some(r), _) => Some(r),
        (None, Some(n)) => Some(n),
        (None, None) => None,
    };

    create_eco_inner(
        db,
        caller,
        company.clone(),
        CreateEcoRequest {
            company: Some(company.as_str().to_string()),
            eco_id: None,
            part_id: req.part_id,
            from_rev,
            to_rev,
            title: req.title,
            reason,
            process_kind: None,
            before_file_id: req.before_file_id,
            after_file_id: None,
            affected_op_seq: None,
            bom_changes: Vec::new(),
            routing_changes: Vec::new(),
            effective_date: None,
            sales_order_id: req.sales_order_id,
            customer_id: req.customer_id,
            wbs_id: None,
            source_ncr_id: None,
            source_capa_id: None,
            workflow_id: None,
            lane: Some("special_order_fast_track".to_string()),
            priority: req.priority,
            assignee: None,
            due_date: None,
            external_issue_key: None,
        },
    )
}

fn create_eco_inner(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    company: CompanyCode,
    req: CreateEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let part_id = req.part_id.trim();
    if part_id.is_empty() {
        return Err(EcmServiceError::Validation(
            "part_id must not be empty".into(),
        ));
    }
    if req.title.trim().is_empty() {
        return Err(EcmServiceError::Validation(
            "title must not be empty".into(),
        ));
    }
    let process_kind = trim_opt(req.process_kind);
    if let Some(kind) = process_kind.as_deref() {
        parse_process_kind(Some(kind))?;
    }
    validate_eco_bom_changes(&req.bom_changes)?;
    validate_eco_routing_changes(&req.routing_changes)?;
    validate_eco_after_file_id(
        db,
        &company,
        part_id,
        req.from_rev.trim(),
        req.to_rev.trim(),
        req.before_file_id.as_deref(),
        req.after_file_id.as_deref(),
    )?;

    let effective_date = parse_opt_naive_date(req.effective_date.as_deref(), "effective_date")?;
    let due_date = parse_opt_naive_date(req.due_date.as_deref(), "due_date")?;

    let eco_id = match req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("ECO-{}", company.as_str()))?;
            format!("ECO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };

    let eco = EcoRecord {
        eco_id: eco_id.clone(),
        company: company.clone(),
        part_id: PartId::new(part_id),
        from_rev: Revision::new(req.from_rev.trim()),
        to_rev: Revision::new(req.to_rev.trim()),
        title: req.title.trim().to_string(),
        reason: trim_opt(req.reason),
        status: "draft".to_string(),
        process_kind,
        before_file_id: trim_opt(req.before_file_id),
        after_file_id: trim_opt(req.after_file_id),
        affected_op_seq: req.affected_op_seq,
        held_work_orders: Vec::new(),
        stale_nc_programs: Vec::new(),
        bom_changes: req.bom_changes,
        effective_date,
        routing_changes: req.routing_changes,
        sales_order_id: trim_opt(req.sales_order_id),
        customer_id: trim_opt(req.customer_id),
        wbs_id: trim_opt(req.wbs_id).map(WbsId::new),
        source_ncr_id: trim_opt(req.source_ncr_id),
        source_capa_id: trim_opt(req.source_capa_id),
        workflow_id: trim_opt(req.workflow_id),
        lane: trim_opt(req.lane),
        priority: trim_opt(req.priority),
        assignee: trim_opt(req.assignee),
        due_date,
        external_issue_key: trim_opt(req.external_issue_key),
        drafted_by: Some(caller.user_id.to_string()),
        rejected_reason: None,
        changes_requested_note: None,
        created_at: Some(Utc::now().to_rfc3339()),
    };

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        &eco_id,
        "eco.created",
        serde_json::to_value(&eco)
            .map_err(|e| EcmServiceError::Internal(format!("serializing eco.created: {e}")))?,
    );
    db.append(&[ev])?;

    let mut workflow_version: Option<u32> = None;
    if eco.workflow_id.is_some()
        && let Some(wf) = resolve_live_workflow_for_eco(db, &company, &eco, false)?
    {
        let snap = capture_eco_workflow_snapshot(db, &company, &caller.actor.id, &eco_id, &wf)?;
        workflow_version = Some(snap.version);
    }

    let notify = json!({
        "kind": "eco.created",
        "company": company.as_str(),
        "eco_id": eco_id,
        "part_id": part_id,
        "actor": caller.actor.id,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "eco_id": eco.eco_id,
            "eco": eco,
            "workflow_version": workflow_version,
        }),
        notify,
    ))
}

/// Returns the full ECO workbench detail: workflow, SLA, signoffs, checklist, comments, audit
/// events, BOM before/after preview, open WO/PO exposure, fit-rule checks, and special-order impact.
pub fn get_eco_detail(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    query: &CompanyOnlyQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let eco = find_company_eco(db, &company, eco_id)?;
    let workflow = resolve_active_workflow_for_eco(db, &company, &eco, true)?;
    let signoffs = db.list_eco_signoffs(&company, eco_id)?;
    let checklist = db.list_eco_checklist_items(&company, eco_id)?;
    let comments_raw = db.list_eco_comments(&company, eco_id)?;
    let comments: Vec<Value> = comments_raw.iter().map(serialize_eco_comment).collect();

    let boms = list_all_master::<BomRecord>(db, &company)?;
    let current_bom_lines: Vec<BomLineRecord> = select_active_bom_for_eco(&boms, &eco)
        .map(|b| b.lines.clone())
        .unwrap_or_default();

    let all_items = list_all_master::<ItemRecord>(db, &company)?;
    let cost_by_part: BTreeMap<String, Decimal> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();
    let effective_date = eco
        .effective_date
        .unwrap_or_else(|| Utc::now().date_naive());
    let preview = |lines: &[BomLineRecord]| {
        build_revision_bom_lines(lines, effective_date, &cost_by_part)
            .into_iter()
            .map(|line| {
                let mut row = json!(line);
                if !cost_by_part.contains_key(line.component_part_id.as_str()) {
                    row["unit_cost"] = Value::Null;
                }
                row
            })
            .collect::<Vec<_>>()
    };
    let before_bom = preview(&current_bom_lines);
    let mut simulated_after_lines = current_bom_lines.clone();
    if !eco.bom_changes.is_empty() {
        apply_eco_bom_changes_to_lines(
            &mut simulated_after_lines,
            &eco.bom_changes,
            effective_date,
            eco.effective_date.is_some(),
        );
    }
    let after_bom = preview(&simulated_after_lines);

    let currency = company_currency(db, &company)?;
    let mut impacted_parts: BTreeSet<String> = BTreeSet::new();
    impacted_parts.insert(eco.part_id.as_str().to_string());
    for ch in &eco.bom_changes {
        if !ch.part_id.as_str().trim().is_empty() {
            impacted_parts.insert(ch.part_id.as_str().trim().to_string());
        }
        if let Some(ref repl) = ch.replacement_part_id
            && !repl.as_str().trim().is_empty()
        {
            impacted_parts.insert(repl.as_str().trim().to_string());
        }
    }
    let open_pos = hydrate_open_purchase_orders(db, &company, currency, Vec::new())?;
    let mut open_po_exposure: Vec<Value> = Vec::new();
    for po in &open_pos {
        if matches!(
            po.status,
            PoStatus::Received | PoStatus::Closed | PoStatus::Cancelled
        ) {
            continue;
        }
        for line in &po.lines {
            let open_qty = (line.ordered_qty - line.received_qty).max(Decimal::ZERO);
            if open_qty > Decimal::ZERO && impacted_parts.contains(line.part_id.as_str()) {
                let exposure_val = (open_qty * line.unit_price).round_dp(2);
                open_po_exposure.push(json!({
                    "po_id": po.id,
                    "vendor_id": po.vendor_id.as_str(),
                    "status": po.status,
                    "line_no": line.line_no,
                    "part_id": line.part_id.as_str(),
                    "description": line.description,
                    "ordered_qty": line.ordered_qty.to_string(),
                    "received_qty": line.received_qty.to_string(),
                    "open_qty": open_qty.to_string(),
                    "unit": line.unit,
                    "unit_price": line.unit_price.to_string(),
                    "open_exposure_value": exposure_val.to_string(),
                    "currency": po.currency,
                    "expected_delivery": line.expected_delivery.map(|d| d.to_string()),
                }));
            }
        }
    }

    let open_work_orders: Vec<WorkOrderRecord> = list_all_master::<WorkOrderRecord>(db, &company)?
        .into_iter()
        .filter(|wo| {
            !matches!(
                wo.status,
                MasterWorkOrderStatus::Completed
                    | MasterWorkOrderStatus::Closed
                    | MasterWorkOrderStatus::Cancelled
            ) && (wo.item_id == eco.part_id
                || wo
                    .components
                    .iter()
                    .any(|c| impacted_parts.contains(c.part_id.as_str())))
        })
        .collect();

    let mut raw_audit_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_id: Some(eco_id.to_string()),
        ..Default::default()
    })?;
    let eco_typed_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        ..Default::default()
    })?;
    let mut seen_event_ids: BTreeSet<String> = raw_audit_events
        .iter()
        .map(|e| e.id.to_string())
        .collect();
    for ev in eco_typed_events {
        let mentions_eco = ev.aggregate_id == eco_id
            || ev
                .payload
                .get("eco_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == eco_id);
        if mentions_eco && seen_event_ids.insert(ev.id.to_string()) {
            raw_audit_events.push(ev);
        }
    }
    raw_audit_events.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.seq.cmp(&b.seq)));
    let submitted_at = raw_audit_events
        .iter()
        .filter(|e| e.event_type == "eco.submitted")
        .map(|e| e.occurred_at)
        .max();
    let audit_events: Vec<Value> = raw_audit_events
        .into_iter()
        .map(|ev| {
            let actor_name = caller.resolve_optional_actor_display_name(&ev.actor_id);
            json!({
                "id": ev.id.to_string(),
                "seq": ev.seq,
                "event_type": ev.event_type,
                "aggregate_type": ev.aggregate_type,
                "aggregate_id": ev.aggregate_id,
                "actor_id": ev.actor_id,
                "actor_name": actor_name,
                "occurred_at": ev.occurred_at.to_rfc3339(),
                "recorded_at": ev.recorded_at.to_rfc3339(),
                "payload": ev.payload,
            })
        })
        .collect();

    let now_utc = Utc::now();
    let mut sla = compute_eco_sla_status(&eco, workflow.as_ref(), &signoffs, submitted_at, now_utc);
    if sla.is_overdue {
        sla.escalation_id = ensure_overdue_ccb_stage_escalation(
            db,
            &company,
            &eco,
            workflow.as_ref(),
            &sla,
            now_utc,
        )?;
    }
    let enriched_eco = enrich_eco_json_with_sla(&eco, &sla);

    let progress = evaluate_workflow_approval_progress(
        db,
        &company,
        &eco,
        workflow.as_ref(),
        &signoffs,
        &checklist,
    )?;
    let fit_gate_failures = merge_fit_gate_failures(
        evaluate_eco_fit_rule_gates(db, &company, &eco)?,
        evaluate_checklist_linked_fit_rule_gates(
            db,
            &company,
            &eco,
            workflow.as_ref(),
            &checklist,
        )?,
    );
    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let special_order_impact =
        compute_special_order_eco_impact(db, &company, &eco, &resolve_actor)?;

    let serialized_signoffs: Vec<Value> = signoffs
        .iter()
        .map(|s| serialize_eco_signoff(caller, s))
        .collect();
    let serialized_checklist: Vec<Value> = checklist
        .iter()
        .map(|c| serialize_eco_checklist_item(caller, c))
        .collect();

    Ok(EcmOutcome::ok(json!({
        "company": company.as_str(),
        "eco": enriched_eco,
        "sla": sla,
        "workflow": workflow.as_ref().map(serialize_eco_workflow),
        "signoffs": serialized_signoffs,
        "checklist": serialized_checklist,
        "comments": comments,
        "audit_events": audit_events,
        "current_bom_lines": current_bom_lines,
        "before_bom": before_bom,
        "after_bom": after_bom,
        "open_work_orders": open_work_orders,
        "open_po_exposure": open_po_exposure,
        "fit_gate_failures": fit_gate_failures,
        "special_order_impact": special_order_impact,
        "approval_progress": {
            "ready_to_approve": progress.ready_to_approve && fit_gate_failures.is_empty(),
            "remaining_stages": progress.remaining_stages,
            "incomplete_required_checklist_items": progress.incomplete_required_checklist_items,
            "incomplete_required_checklist_count": progress.incomplete_required_checklist_count,
            "missing_required_artifacts": progress.missing_required_artifacts,
            "missing_required_artifact_reasons": progress.missing_required_artifact_reasons,
            "fit_gate_failures": fit_gate_failures,
        },
    })))
}

/// Explicitly links an ECO to a customer sales order and recomputes special-order impact.
pub fn link_sales_order(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    query: &CompanyOnlyQuery,
    req: LinkEcoSalesOrderRequest,
) -> EcmServiceResult<EcmOutcome> {
    let company_hint = req.company.as_deref().or(query.company.as_deref());
    let company = resolve_company_code(db, caller.actor, company_hint)?;
    enforce_eco_so_link_write(caller, &company)?;

    let sales_order_id = req.sales_order_id.trim();
    if sales_order_id.is_empty() {
        return Err(EcmServiceError::Validation(
            "sales_order_id must not be empty".into(),
        ));
    }

    let eco = find_company_eco(db, &company, eco_id)?;
    let so = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, sales_order_id))?
        .filter(|s| s.data.company == company)
        .map(|s| s.data)
        .ok_or_else(|| {
            EcmServiceError::NotFound(format!(
                "Sales order '{sales_order_id}' not found in company '{}'",
                company.as_str()
            ))
        })?;

    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let customer_notified = req.customer_notified.unwrap_or(false);
    let linked_by_name =
        caller.resolve_actor_display_name(caller.user_id, Some(caller.display_name));
    let linked_at = Utc::now().to_rfc3339();

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        &eco.eco_id,
        "eco.sales_order_linked",
        json!({
            "eco_id": eco.eco_id,
            "sales_order_id": so.id,
            "customer_id": so.customer_id.as_str(),
            "reason": reason,
            "customer_notified": customer_notified,
            "linked_by": caller.user_id,
            "linked_by_name": linked_by_name,
            "linked_at": linked_at,
        }),
    );
    db.append(&[ev])?;

    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let special_order_impact =
        compute_special_order_eco_impact(db, &company, &eco, &resolve_actor)?;

    let notify = json!({
        "kind": "eco.sales_order_linked",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "sales_order_id": so.id,
        "customer_notified": customer_notified,
        "actor": caller.user_id,
        "actor_name": linked_by_name,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "sales_order_id": so.id,
            "customer_id": so.customer_id.as_str(),
            "reason": reason,
            "customer_notified": customer_notified,
            "linked_by": caller.user_id,
            "linked_by_name": linked_by_name,
            "linked_at": linked_at,
            "special_order_impact": special_order_impact,
        }),
        notify,
    ))
}

/// Computes live material, labor, margin, and schedule impact of an ECO on open sales orders.
pub fn get_special_order_impact(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    query: &CompanyOnlyQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let eco = find_company_eco(db, &company, eco_id)?;
    let resolve_actor = |uid: &str, fb: Option<&str>| caller.resolve_actor_display_name(uid, fb);
    let impact = compute_special_order_eco_impact(db, &company, &eco, &resolve_actor)?;
    Ok(EcmOutcome::ok(impact))
}

/// Patches metadata or substantive fields on an unimplemented ECO, superseding prior sign-offs
/// when substantive technical content changes.
pub fn patch_eco(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: PatchEcoRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lc, &company, None, Permission::EditEngineeringMaster)?;

    let mut eco = find_company_eco(db, &company, eco_id)?;
    let status_lower = eco.status.trim().to_ascii_lowercase();
    if status_lower == "implemented" {
        return Err(EcmServiceError::conflict("Implemented ECOs are immutable"));
    }
    let touches_substantive = req.title.is_some()
        || req.reason.is_some()
        || req.part_id.is_some()
        || req.from_rev.is_some()
        || req.to_rev.is_some()
        || req.process_kind.is_some()
        || req.before_file_id.is_some()
        || req.after_file_id.is_some()
        || req.affected_op_seq.is_some()
        || req.bom_changes.is_some()
        || req.routing_changes.is_some()
        || req.effective_date.is_some()
        || req.workflow_id.is_some()
        || req.lane.is_some()
        || req.sales_order_id.is_some()
        || req.customer_id.is_some();
    if !matches!(status_lower.as_str(), "draft" | "changes_requested") && touches_substantive {
        return Err(EcmServiceError::conflict(format!(
            "ECO cannot be modified while in status '{}'; request changes first to edit substantive fields",
            eco.status
        )));
    }

    if let Some(ref pid) = req.part_id {
        let trimmed = pid.trim();
        if trimmed.is_empty() {
            return Err(EcmServiceError::Validation(
                "part_id must not be empty".into(),
            ));
        }
        eco.part_id = PartId::new(trimmed);
    }
    if let Some(ref title) = req.title {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(EcmServiceError::Validation(
                "title must not be empty".into(),
            ));
        }
        eco.title = trimmed.to_string();
    }
    if let Some(ref reason) = req.reason {
        let trimmed = reason.trim();
        eco.reason = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ref from_rev) = req.from_rev
        && !from_rev.trim().is_empty()
    {
        eco.from_rev = Revision::new(from_rev.trim());
    }
    if let Some(ref to_rev) = req.to_rev
        && !to_rev.trim().is_empty()
    {
        eco.to_rev = Revision::new(to_rev.trim());
    }
    if let Some(ref pk) = req.process_kind {
        let _ = parse_process_kind(Some(pk.as_str()))?;
        eco.process_kind = Some(pk.trim().to_string());
    }
    if let Some(ref bf) = req.before_file_id {
        eco.before_file_id = (!bf.trim().is_empty()).then(|| bf.trim().to_string());
    }
    if let Some(ref af) = req.after_file_id {
        eco.after_file_id = (!af.trim().is_empty()).then(|| af.trim().to_string());
    }
    if (req.part_id.is_some()
        || req.after_file_id.is_some()
        || req.before_file_id.is_some()
        || req.from_rev.is_some()
        || req.to_rev.is_some())
        && eco.after_file_id.is_some()
    {
        validate_eco_after_file_id(
            db,
            &company,
            eco.part_id.as_str(),
            eco.from_rev.as_str(),
            eco.to_rev.as_str(),
            eco.before_file_id.as_deref(),
            eco.after_file_id.as_deref(),
        )?;
    }
    if let Some(op_seq) = req.affected_op_seq {
        eco.affected_op_seq = Some(op_seq);
    }
    if let Some(bom_changes) = req.bom_changes {
        validate_eco_bom_changes(&bom_changes)?;
        eco.bom_changes = bom_changes;
    }
    if let Some(routing_changes) = req.routing_changes {
        validate_eco_routing_changes(&routing_changes)?;
        eco.routing_changes = routing_changes;
    }
    if let Some(ref eff) = req.effective_date {
        eco.effective_date = parse_opt_naive_date(Some(eff.as_str()), "effective_date")?;
    }
    let prev_workflow_id = eco.workflow_id.clone();
    if let Some(ref wf) = req.workflow_id {
        eco.workflow_id = (!wf.trim().is_empty()).then(|| wf.trim().to_string());
    }
    if let Some(ref lane) = req.lane {
        eco.lane = (!lane.trim().is_empty()).then(|| lane.trim().to_string());
    }
    if let Some(ref prio) = req.priority {
        eco.priority = (!prio.trim().is_empty()).then(|| prio.trim().to_string());
    }
    if let Some(ref assignee) = req.assignee {
        eco.assignee = (!assignee.trim().is_empty()).then(|| assignee.trim().to_string());
    }
    if let Some(ref due) = req.due_date {
        eco.due_date = parse_opt_naive_date(Some(due.as_str()), "due_date")?;
    }
    if let Some(ref key) = req.external_issue_key {
        eco.external_issue_key = (!key.trim().is_empty()).then(|| key.trim().to_string());
    }
    if let Some(ref so) = req.sales_order_id {
        eco.sales_order_id = (!so.trim().is_empty()).then(|| so.trim().to_string());
    }
    if let Some(ref cust) = req.customer_id {
        eco.customer_id = (!cust.trim().is_empty()).then(|| cust.trim().to_string());
    }
    if let Some(ref wbs) = req.wbs_id {
        eco.wbs_id = (!wbs.trim().is_empty()).then(|| WbsId::new(wbs.trim()));
    }

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let superseded_signoffs = if touches_substantive {
        supersede_approved_signoffs(db, &company, eco_id)?
    } else {
        0
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        eco_id,
        "eco.updated",
        serde_json::to_value(&eco)
            .map_err(|e| EcmServiceError::Internal(format!("serializing eco.updated: {e}")))?,
    );
    db.append(&[ev])?;

    if eco.workflow_id != prev_workflow_id
        && eco.workflow_id.is_some()
        && let Some(wf) = resolve_live_workflow_for_eco(db, &company, &eco, false)?
    {
        let _ = capture_eco_workflow_snapshot(db, &company, &caller.actor.id, eco_id, &wf)?;
    }

    let notify = json!({
        "kind": "eco.updated",
        "company": company.as_str(),
        "eco_id": eco_id,
        "actor": caller.user_id,
    });
    Ok(EcmOutcome::with_event(
        json!({
            "eco": eco,
            "superseded_signoffs": superseded_signoffs,
        }),
        notify,
    ))
}

fn active_pending_ccb_stages(
    workflow: &EcoWorkflowRow,
    signoffs: &[EcoSignoffRow],
) -> Vec<EcoWorkflowStage> {
    let mut ordered: Vec<(usize, EcoWorkflowStage)> = parse_workflow_stages(workflow)
        .into_iter()
        .enumerate()
        .collect();
    ordered.sort_by_key(|(orig_idx, st)| (st.order, *orig_idx));
    let sorted: Vec<EcoWorkflowStage> = ordered.into_iter().map(|(_, st)| st).collect();

    let mut active = Vec::new();
    for (idx, st) in sorted.iter().enumerate() {
        let required_approvals = st.min_approvals.max(1) as usize;
        if stage_approved_actor_count(&st.stage_id, signoffs) >= required_approvals {
            continue;
        }
        let is_sequential = st.mode.trim().eq_ignore_ascii_case("sequential");
        let blocked = sorted[..idx].iter().any(|prev| {
            let must_precede = prev.order < st.order || is_sequential;
            must_precede
                && stage_approved_actor_count(&prev.stage_id, signoffs)
                    < prev.min_approvals.max(1) as usize
        });
        if !blocked {
            active.push(st.clone());
        }
    }
    active
}

fn enforce_checklist_write(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> EcmServiceResult<()> {
    enforce_ccb_human_actor(caller, company, "update ECO checklist items")?;
    if Authorizer::check_any(caller.actor, PERMS_ECO_CHECKLIST_WRITE, company, None).is_ok() {
        return Ok(());
    }
    if eco.status.eq_ignore_ascii_case("in_review")
        && let Some(workflow) = resolve_active_workflow_for_eco(db, company, eco, true)?
    {
        let signoffs = db.list_eco_signoffs(company, &eco.eco_id)?;
        let active_stages = active_pending_ccb_stages(&workflow, &signoffs);
        let is_stage_reviewer = active_stages.iter().any(|st| {
            !st.roles.is_empty() && actor_matches_stage_roles(&caller.actor.roles, &st.roles)
        });
        if is_stage_reviewer {
            return Ok(());
        }
    }
    Err(EcmServiceError::Forbidden(
        "Updating ECO checklist items requires Engineering, Quality, Administrator, or active CCB stage reviewer permission"
            .into(),
    ))
}

/// Updates completion state (and optionally label/required status) of an ECO checklist item.
pub fn patch_checklist_item(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    item_id: &str,
    req: PatchEcoChecklistItemRequest,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_ccb_human_actor(caller, &company, "update ECO checklist items")?;

    let mut eco = find_company_eco(db, &company, eco_id)?;
    enforce_checklist_write(db, caller, &company, &eco)?;
    if req.required.is_some() || req.label.is_some() {
        enforce_write(lc, &company, None, Permission::ApproveEco)?;
    }

    let existing_items = db.list_eco_checklist_items(&company, eco_id)?;
    let mut item = existing_items
        .into_iter()
        .find(|c| c.id == item_id)
        .ok_or_else(|| {
            EcmServiceError::NotFound(format!(
                "checklist item '{item_id}' not found on ECO '{eco_id}'"
            ))
        })?;

    let status_lower = eco.status.trim().to_ascii_lowercase();
    if matches!(
        status_lower.as_str(),
        "approved" | "implemented" | "released" | "rejected"
    ) {
        return Err(EcmServiceError::conflict(format!(
            "Cannot modify checklist items on an ECO in '{}' status",
            eco.status
        )));
    }
    if status_lower == "in_review" && item.required && req.required == Some(false) {
        return Err(EcmServiceError::conflict(
            "Cannot downgrade a required checklist item while ECO is in review",
        ));
    }

    item.completed = req.completed;
    if req.completed {
        item.completed_by = Some(caller.user_id.to_string());
        item.completed_at = Some(Utc::now().to_rfc3339());
    } else {
        item.completed_by = None;
        item.completed_at = None;
    }
    if let Some(ref lbl) = req.label
        && !lbl.trim().is_empty()
    {
        item.label = lbl.trim().to_string();
    }
    if let Some(required) = req.required {
        item.required = required;
    }

    db.upsert_eco_checklist_item(&item)?;

    let note_opt = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut audit_events = vec![EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        ECM_WRITER_ID,
        "eco",
        &eco.eco_id,
        "eco.checklist_item_updated",
        json!({
            "eco_id": eco.eco_id,
            "item_id": item.id,
            "label": item.label,
            "completed": item.completed,
            "completed_by": item.completed_by,
            "note": note_opt,
        }),
    )];

    let mut auto_approved = false;
    let mut auto_approval_note: Option<String> = None;
    if req.completed && eco.status.eq_ignore_ascii_case("in_review") {
        let workflow = resolve_active_workflow_for_eco(db, &company, &eco, true)?;
        let signoffs = db.list_eco_signoffs(&company, eco_id)?;
        let checklist = db.list_eco_checklist_items(&company, eco_id)?;
        let progress = evaluate_workflow_approval_progress(
            db,
            &company,
            &eco,
            workflow.as_ref(),
            &signoffs,
            &checklist,
        )?;
        let fit_gate_failures = merge_fit_gate_failures(
            evaluate_eco_fit_rule_gates(db, &company, &eco)?,
            evaluate_checklist_linked_fit_rule_gates(
                db,
                &company,
                &eco,
                workflow.as_ref(),
                &checklist,
            )?,
        );
        if progress.ready_to_approve && fit_gate_failures.is_empty() {
            let has_approve_perm =
                Authorizer::check(caller.actor, Permission::ApproveEco, &company, None).is_ok();
            let passes_sod = enforce_eco_separation_of_duties(
                db,
                &company,
                &eco,
                workflow.as_ref(),
                caller,
                false,
                false,
            )
            .is_ok();
            if has_approve_perm && passes_sod {
                let previous_status = eco.status.clone();
                eco.status = "approved".to_string();
                auto_approved = true;
                db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;
                audit_events.push(EventEnvelope::new(
                    company.clone(),
                    None,
                    &caller.actor.id,
                    ECM_WRITER_ID,
                    "eco",
                    &eco.eco_id,
                    "eco.approved",
                    json!({
                        "eco_id": eco.eco_id,
                        "approved_by": caller.user_id,
                        "stage_id": Value::Null,
                        "previous_status": previous_status,
                        "auto_approved": true,
                        "checklist_item_id": item.id,
                    }),
                ));
            } else if !has_approve_perm {
                auto_approval_note = Some(
                    "Checklist item saved. An authorized approver must sign off or approve this ECO."
                        .to_string(),
                );
            } else {
                auto_approval_note = Some(
                    "Checklist item saved. Separation of duties requires another authorized approver to approve this ECO."
                        .to_string(),
                );
            }
        }
    }
    db.append(&audit_events)?;

    let mut payload = json!({
        "item": serialize_eco_checklist_item(caller, &item),
        "eco": eco,
        "auto_approved": auto_approved,
    });
    if let Some(note) = auto_approval_note {
        payload["note"] = json!(note);
    }
    Ok(EcmOutcome::ok(payload))
}

/// Lists threaded review comments on an ECO.
pub fn list_comments(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    query: &CompanyOnlyQuery,
) -> EcmServiceResult<EcmOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let _ = find_company_eco(db, &company, eco_id)?;
    let rows = db.list_eco_comments(&company, eco_id)?;
    let comments: Vec<Value> = rows.iter().map(serialize_eco_comment).collect();

    Ok(EcmOutcome::ok(json!({
        "company": company.as_str(),
        "eco_id": eco_id,
        "comments": comments,
    })))
}

/// Appends a threaded review comment (with `@mention` extraction) to an ECO.
pub fn create_comment(
    db: &TenantDb,
    caller: &EcmCaller<'_>,
    eco_id: &str,
    req: PostEcoCommentRequest,
) -> EcmServiceResult<EcmOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_ccb_human_actor(caller, &company, "post comments on engineering change orders")?;

    let _ = find_company_eco(db, &company, eco_id)?;
    let comment_body = req.body.trim();
    if comment_body.is_empty() {
        return Err(EcmServiceError::Validation(
            "comment body must not be empty".into(),
        ));
    }

    let mentions = extract_at_mentions(comment_body);
    let row = EcoCommentRow {
        id: format!("CMT-{}", Uuid::now_v7()),
        eco_id: eco_id.to_string(),
        company: company.clone(),
        author_id: caller.user_id.to_string(),
        author_name: caller.display_name.to_string(),
        body: comment_body.to_string(),
        mentions_json: serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".into()),
        created_at: Utc::now().to_rfc3339(),
    };
    db.insert_eco_comment(&row)?;

    let notify = json!({
        "kind": "eco.comment_added",
        "company": company.as_str(),
        "eco_id": eco_id,
        "comment_id": row.id,
        "author_id": row.author_id,
        "author_name": row.author_name,
        "body": row.body,
        "mentions": mentions,
    });
    Ok(EcmOutcome::with_event(
        json!({ "comment": serialize_eco_comment(&row) }),
        notify,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use bomcad_cad_bridge::service::CadHostRoots;
    use bomcad_erp_core::{Actor, ErpError, Role};

    use super::*;
    use crate::service::lifecycle::{EcoSignoffRequest, SubmitEcoRequest, signoff_eco, submit_eco};
    use crate::service::workflows::{UpsertEcoWorkflowRequest, create_workflow};
    use bomcad_master::eco_workflows::EcoWorkflowChecklistTemplate;

    fn test_roots() -> CadHostRoots {
        CadHostRoots {
            tenant_dir: PathBuf::from("/tmp/bomcad-ecm-ecos-test"),
            tenants_dir: PathBuf::from("/tmp/bomcad-ecm-ecos-test"),
            workspace_root: None,
        }
    }

    fn make_caller<'a>(
        actor: &'a Actor,
        is_agent: bool,
        roots: &'a CadHostRoots,
        names: &'a BTreeMap<String, String>,
        resolver: &'a dyn Fn(&str) -> Option<(String, String)>,
    ) -> EcmCaller<'a> {
        EcmCaller {
            tenant: "test-co",
            user_id: actor.id.as_str(),
            display_name: actor.display_name.as_str(),
            actor,
            is_agent,
            is_local_owner: false,
            active_member_count: 3,
            host_roots: roots,
            resolve_user: resolver,
            member_names: names,
        }
    }

    fn is_forbidden(err: &EcmServiceError) -> bool {
        matches!(
            err,
            EcmServiceError::Forbidden(_) | EcmServiceError::Erp(ErpError::Unauthorized { .. })
        )
    }

    fn actor_with(id: &str, name: &str, role: Role, company: &CompanyCode) -> Actor {
        Actor {
            id: id.into(),
            display_name: name.into(),
            roles: vec![role],
            allowed_companies: vec![company.clone()],
            allowed_plants: vec![],
        }
    }

    #[test]
    fn create_and_patch_eco_require_engineering_master_permission() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;

        let make_create = |eco_id: &str| -> CreateEcoRequest {
            serde_json::from_value(json!({
                "company": "US01",
                "eco_id": eco_id,
                "part_id": "BRK-200",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Tighten bore tolerance",
            }))
            .expect("create eco request")
        };

        let eng_actor = actor_with("eng-1", "Kelly Engineer", Role::Engineer, &company);
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        create_eco(&db, &eng, make_create("ECO-RBAC-1")).expect("engineer creates ECO");
        patch_eco(
            &db,
            &eng,
            "ECO-RBAC-1",
            PatchEcoRequest {
                company: Some("US01".into()),
                priority: Some("high".into()),
                ..Default::default()
            },
        )
        .expect("engineer patches draft ECO");

        for denied_role in [
            Role::SalesRep,
            Role::Accountant,
            Role::WarehouseOperator,
            Role::Buyer,
            Role::Planner,
            Role::ShopFloorOperator,
            Role::QualityInspector,
            Role::Auditor,
            Role::Agent,
        ] {
            let actor = actor_with(
                &format!("u-{denied_role:?}"),
                &format!("User {denied_role:?}"),
                denied_role,
                &company,
            );
            let caller = make_caller(&actor, denied_role == Role::Agent, &roots, &names, &resolver);
            let create_err = create_eco(&db, &caller, make_create("ECO-DENIED"))
                .expect_err("non-engineering role must not create ECO");
            assert!(
                is_forbidden(&create_err),
                "role {denied_role:?} create error={create_err:?}"
            );
            let patch_err = patch_eco(
                &db,
                &caller,
                "ECO-RBAC-1",
                PatchEcoRequest {
                    company: Some("US01".into()),
                    title: Some("Unauthorized edit".into()),
                    ..Default::default()
                },
            )
            .expect_err("non-engineering role must not patch ECO");
            assert!(
                is_forbidden(&patch_err),
                "role {denied_role:?} patch error={patch_err:?}"
            );
        }

        let eng_agent = make_caller(&eng_actor, true, &roots, &names, &resolver);
        let err = create_eco(&db, &eng_agent, make_create("ECO-AGENT"))
            .expect_err("agent token must not create ECO");
        assert!(is_forbidden(&err));
    }

    #[test]
    fn checklist_patch_restricts_roles_and_allows_active_ccb_stage_reviewer() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;

        let admin_actor = Actor::system_admin("admin-1");
        let eng_actor = actor_with("eng-1", "Kelly Engineer", Role::Engineer, &company);
        let qa_actor = actor_with("qa-1", "Quinn Quality", Role::QualityInspector, &company);
        let planner_actor = actor_with("pln-1", "Austin Planner", Role::Planner, &company);
        let admin = make_caller(&admin_actor, false, &roots, &names, &resolver);
        let eng = make_caller(&eng_actor, false, &roots, &names, &resolver);
        let qa = make_caller(&qa_actor, false, &roots, &names, &resolver);
        let planner = make_caller(&planner_actor, false, &roots, &names, &resolver);

        create_workflow(
            &db,
            &admin,
            UpsertEcoWorkflowRequest {
                company: Some("US01".into()),
                workflow_id: Some("WF-SEQ-CHK".into()),
                name: "QA then Mfg Release".into(),
                lane: "standard_ccb".into(),
                mode: None,
                sla_hours: Some(24),
                stages: vec![
                    EcoWorkflowStage {
                        stage_id: "stg-qa".into(),
                        name: "Quality Review".into(),
                        order: 1,
                        mode: "sequential".into(),
                        roles: vec!["quality_inspector".into()],
                        min_approvals: 1,
                        sla_hours: Some(12),
                        escalation_role: None,
                        escalation_user_id: None,
                    },
                    EcoWorkflowStage {
                        stage_id: "stg-mfg".into(),
                        name: "Manufacturing Release".into(),
                        order: 2,
                        mode: "sequential".into(),
                        roles: vec!["planner".into()],
                        min_approvals: 1,
                        sla_hours: Some(12),
                        escalation_role: None,
                        escalation_user_id: None,
                    },
                ],
                required_checklist: vec![EcoWorkflowChecklistTemplate {
                    label: "Drawing tolerances verified".into(),
                    required: true,
                    linked_rule_id: None,
                }],
                required_artifacts: Vec::new(),
                block_self_approval: true,
                is_default: false,
            },
        )
        .expect("create workflow");

        let create_req: CreateEcoRequest = serde_json::from_value(json!({
            "company": "US01",
            "eco_id": "ECO-CHK-ROLE-1",
            "part_id": "BRK-300",
            "from_rev": "A",
            "to_rev": "B",
            "title": "Update mounting hole chamfer",
            "workflow_id": "WF-SEQ-CHK",
        }))
        .expect("create eco req");
        create_eco(&db, &eng, create_req).expect("create eco");

        let sub = submit_eco(
            &db,
            &eng,
            "ECO-CHK-ROLE-1",
            SubmitEcoRequest {
                company: Some("US01".into()),
                workflow_id: None,
                note: None,
            },
        )
        .expect("submit eco");
        let item_id = sub.data["checklist"][0]["id"]
            .as_str()
            .expect("item id")
            .to_string();

        // While stage 1 (QA) is pending, Planner (stage 2) and non-CCB roles are blocked.
        for denied_role in [
            Role::SalesRep,
            Role::Accountant,
            Role::WarehouseOperator,
            Role::Buyer,
            Role::Planner,
            Role::Auditor,
            Role::Agent,
        ] {
            let actor = actor_with(
                &format!("chk-{denied_role:?}"),
                &format!("Chk {denied_role:?}"),
                denied_role,
                &company,
            );
            let caller = make_caller(&actor, denied_role == Role::Agent, &roots, &names, &resolver);
            let err = patch_checklist_item(
                &db,
                &caller,
                "ECO-CHK-ROLE-1",
                &item_id,
                PatchEcoChecklistItemRequest {
                    company: Some("US01".into()),
                    completed: true,
                    label: None,
                    required: None,
                    note: None,
                },
            )
            .expect_err("unauthorized caller must not update checklist item");
            assert!(
                is_forbidden(&err),
                "role {denied_role:?} checklist error={err:?}"
            );
        }

        // QA signs stage 1, activating stage 2 (Planner).
        signoff_eco(
            &db,
            &qa,
            "ECO-CHK-ROLE-1",
            EcoSignoffRequest {
                company: Some("US01".into()),
                stage_id: "stg-qa".into(),
                stage_name: None,
                role: Some("quality_inspector".into()),
                decision: "approved".into(),
                comment: None,
                single_owner_override: false,
            },
        )
        .expect("qa signoff");

        // Now Planner matches the active pending CCB stage and may update the checklist item.
        let pln_res = patch_checklist_item(
            &db,
            &planner,
            "ECO-CHK-ROLE-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: true,
                label: None,
                required: None,
                note: Some("Shop routing checked".into()),
            },
        )
        .expect("active CCB stage reviewer should update checklist item");
        assert_eq!(pln_res.data["item"]["completed"], true);
        assert_eq!(pln_res.data["auto_approved"], false);
        assert_eq!(pln_res.data["eco"]["status"], "in_review");
    }

    #[test]
    fn checklist_completion_blocks_auto_approve_for_non_approver_and_eco_author() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;

        let admin_actor = Actor::system_admin("admin-1");
        let author_actor = actor_with("eng-author", "Kelly Author", Role::Engineer, &company);
        let peer_eng_actor = actor_with("eng-peer", "Dana Reviewer", Role::Engineer, &company);
        let qa_actor = actor_with("qa-1", "Quinn Quality", Role::QualityInspector, &company);
        let admin = make_caller(&admin_actor, false, &roots, &names, &resolver);
        let author = make_caller(&author_actor, false, &roots, &names, &resolver);
        let peer_eng = make_caller(&peer_eng_actor, false, &roots, &names, &resolver);
        let qa = make_caller(&qa_actor, false, &roots, &names, &resolver);

        create_workflow(
            &db,
            &admin,
            UpsertEcoWorkflowRequest {
                company: Some("US01".into()),
                workflow_id: Some("WF-CHK-SOD".into()),
                name: "Single Eng Signoff with Checklist".into(),
                lane: "standard_ccb".into(),
                mode: None,
                sla_hours: Some(24),
                stages: vec![EcoWorkflowStage {
                    stage_id: "stg-eng".into(),
                    name: "Engineering Review".into(),
                    order: 1,
                    mode: "sequential".into(),
                    roles: vec!["engineer".into()],
                    min_approvals: 1,
                    sla_hours: Some(24),
                    escalation_role: None,
                    escalation_user_id: None,
                }],
                required_checklist: vec![EcoWorkflowChecklistTemplate {
                    label: "Verify fastener torque spec".into(),
                    required: true,
                    linked_rule_id: None,
                }],
                required_artifacts: Vec::new(),
                block_self_approval: true,
                is_default: false,
            },
        )
        .expect("create workflow");

        let create_req: CreateEcoRequest = serde_json::from_value(json!({
            "company": "US01",
            "eco_id": "ECO-SOD-CHK-1",
            "part_id": "BRK-400",
            "from_rev": "A",
            "to_rev": "B",
            "title": "Add threadlocker note",
            "workflow_id": "WF-CHK-SOD",
        }))
        .expect("create eco req");
        create_eco(&db, &author, create_req).expect("author creates ECO");

        let sub = submit_eco(
            &db,
            &author,
            "ECO-SOD-CHK-1",
            SubmitEcoRequest {
                company: Some("US01".into()),
                workflow_id: None,
                note: None,
            },
        )
        .expect("submit eco");
        let item_id = sub.data["checklist"][0]["id"]
            .as_str()
            .expect("item id")
            .to_string();

        // Peer engineer signs the CCB stage while the required checklist item is still incomplete.
        let sgn = signoff_eco(
            &db,
            &peer_eng,
            "ECO-SOD-CHK-1",
            EcoSignoffRequest {
                company: Some("US01".into()),
                stage_id: "stg-eng".into(),
                stage_name: None,
                role: Some("engineer".into()),
                decision: "approved".into(),
                comment: None,
                single_owner_override: false,
            },
        )
        .expect("peer engineer signoff");
        assert_eq!(sgn.data["auto_approved"], false);
        assert_eq!(sgn.data["eco"]["status"], "in_review");

        // 1. QualityInspector lacks ApproveEco: checklist saves cleanly, ECO stays in_review.
        let qa_chk = patch_checklist_item(
            &db,
            &qa,
            "ECO-SOD-CHK-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: true,
                label: None,
                required: None,
                note: None,
            },
        )
        .expect("QA completes checklist item");
        assert_eq!(qa_chk.data["item"]["completed"], true);
        assert_eq!(qa_chk.data["auto_approved"], false);
        assert_eq!(qa_chk.data["eco"]["status"], "in_review");
        assert!(qa_chk.data["note"].as_str().is_some_and(|s| !s.is_empty()));

        // Reset item to incomplete so we can test ECO author SoD block.
        patch_checklist_item(
            &db,
            &qa,
            "ECO-SOD-CHK-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: false,
                label: None,
                required: None,
                note: None,
            },
        )
        .expect("reset checklist item");

        // 2. ECO author holds ApproveEco but fails separation of duties: ECO stays in_review.
        let author_chk = patch_checklist_item(
            &db,
            &author,
            "ECO-SOD-CHK-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: true,
                label: None,
                required: None,
                note: None,
            },
        )
        .expect("author completes checklist item");
        assert_eq!(author_chk.data["item"]["completed"], true);
        assert_eq!(author_chk.data["auto_approved"], false);
        assert_eq!(author_chk.data["eco"]["status"], "in_review");
        assert!(
            author_chk.data["note"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().contains("separation of duties"))
        );

        let events_before = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("eco".into()),
                aggregate_id: Some("ECO-SOD-CHK-1".into()),
                event_type: Some("eco.approved".into()),
                ..Default::default()
            })
            .expect("query approved events");
        assert!(
            events_before.is_empty(),
            "no eco.approved event should exist before authorized approver finishes checklist"
        );

        // Reset item and let non-author peer engineer (ApproveEco + passes SoD) complete it.
        patch_checklist_item(
            &db,
            &peer_eng,
            "ECO-SOD-CHK-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: false,
                label: None,
                required: None,
                note: None,
            },
        )
        .expect("reset checklist item");

        let peer_chk = patch_checklist_item(
            &db,
            &peer_eng,
            "ECO-SOD-CHK-1",
            &item_id,
            PatchEcoChecklistItemRequest {
                company: Some("US01".into()),
                completed: true,
                label: None,
                required: None,
                note: None,
            },
        )
        .expect("peer approver completes checklist item");
        assert_eq!(peer_chk.data["item"]["completed"], true);
        assert_eq!(peer_chk.data["auto_approved"], true);
        assert_eq!(peer_chk.data["eco"]["status"], "approved");

        let events_after = db
            .query(&EventFilter {
                company: Some(company),
                aggregate_type: Some("eco".into()),
                aggregate_id: Some("ECO-SOD-CHK-1".into()),
                event_type: Some("eco.approved".into()),
                ..Default::default()
            })
            .expect("query approved events after peer completion");
        assert_eq!(events_after.len(), 1);
        assert_eq!(events_after[0].payload["approved_by"], "eng-peer");
    }

    #[test]
    fn special_order_request_allows_sales_rep_forces_fast_track_and_blocks_auditor() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))
            .expect("master schema");
        let company = CompanyCode::new("US01");
        let roots = test_roots();
        let names = BTreeMap::new();
        let resolver = |_: &str| None;

        let sales_actor = actor_with("sales-1", "Sam Sales", Role::SalesRep, &company);
        let auditor_actor = actor_with("aud-1", "Alex Auditor", Role::Auditor, &company);
        let sales = make_caller(&sales_actor, false, &roots, &names, &resolver);
        let sales_agent = make_caller(&sales_actor, true, &roots, &names, &resolver);
        let auditor = make_caller(&auditor_actor, false, &roots, &names, &resolver);

        let direct_eco_req: CreateEcoRequest = serde_json::from_value(json!({
            "company": "US01",
            "part_id": "VALVE-100",
            "from_rev": "A",
            "to_rev": "B",
            "title": "Direct master redline attempt",
        }))
        .expect("create eco request");
        let direct_err =
            create_eco(&db, &sales, direct_eco_req).expect_err("sales rep cannot author ECO");
        assert!(is_forbidden(&direct_err), "unexpected error: {direct_err:?}");

        let special_req: CreateSpecialOrderRequest = serde_json::from_value(json!({
            "company": "US01",
            "part_id": "VALVE-100",
            "title": "Custom flange port for SO-900",
            "reason": "Customer manifold clearance",
            "notes": "Ship with anodized finish",
            "sales_order_id": "SO-900",
            "customer_id": "CUST-42",
            "cad_file_id": "FILE-000010",
            "priority": "urgent",
            "lane": "standard_ccb",
            "bom_changes": [{ "action": "add", "part_id": "HACK-99" }],
        }))
        .expect("special order request");
        let created = create_special_order_request(&db, &sales, special_req)
            .expect("sales rep creates special-order request");
        assert_eq!(created.data["eco"]["status"], "draft");
        assert_eq!(created.data["eco"]["lane"], "special_order_fast_track");
        assert!(created.data["eco"]["process_kind"].is_null());
        assert!(created.data["eco"]["affected_op_seq"].is_null());
        assert_eq!(created.data["eco"]["from_rev"], "A");
        assert_eq!(created.data["eco"]["to_rev"], "B");
        assert_eq!(created.data["eco"]["sales_order_id"], "SO-900");
        assert_eq!(created.data["eco"]["customer_id"], "CUST-42");
        assert_eq!(created.data["eco"]["before_file_id"], "FILE-000010");
        assert_eq!(
            created.data["eco"]["reason"],
            "Customer manifold clearance\n\nShip with anodized finish"
        );
        assert!(
            created.data["eco"]
                .get("bom_changes")
                .and_then(|v| v.as_array())
                .map_or(true, Vec::is_empty),
            "special-order request should not carry bom_changes: {}",
            created.data["eco"]
        );
        assert!(
            created.data["eco"]
                .get("routing_changes")
                .and_then(|v| v.as_array())
                .map_or(true, Vec::is_empty),
            "special-order request should not carry routing_changes: {}",
            created.data["eco"]
        );
        assert_eq!(created.notify_events.len(), 1);
        assert_eq!(created.notify_events[0]["kind"], "eco.created");

        let notes_only_req: CreateSpecialOrderRequest = serde_json::from_value(json!({
            "company": "US01",
            "part_id": "VALVE-100",
            "from_rev": "B",
            "title": "Config quote tweak",
            "notes": "Metric mounting holes",
        }))
        .expect("notes-only special order request");
        let created_notes = create_special_order_request(&db, &sales, notes_only_req)
            .expect("notes-only special-order request succeeds");
        assert_eq!(created_notes.data["eco"]["from_rev"], "B");
        assert_eq!(created_notes.data["eco"]["to_rev"], "C");
        assert_eq!(created_notes.data["eco"]["reason"], "Metric mounting holes");
        assert_eq!(created_notes.data["eco"]["lane"], "special_order_fast_track");

        let auditor_req: CreateSpecialOrderRequest = serde_json::from_value(json!({
            "company": "US01",
            "part_id": "VALVE-100",
            "title": "Auditor special-order attempt",
        }))
        .expect("auditor request");
        let auditor_err = create_special_order_request(&db, &auditor, auditor_req.clone())
            .expect_err("auditor cannot submit special-order request");
        assert!(is_forbidden(&auditor_err), "unexpected error: {auditor_err:?}");

        let agent_err = create_special_order_request(&db, &sales_agent, auditor_req)
            .expect_err("agent token cannot submit special-order request");
        assert!(is_forbidden(&agent_err), "unexpected error: {agent_err:?}");
    }
}
