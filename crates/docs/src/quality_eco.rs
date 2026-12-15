//! ECO Release Package, Non-Conformance Report (NCR), and 8D CAPA PDFs.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use bomcad_docs_pdf::eco_packet::{EcoPacketSigners, render_eco_release_packet_pdf_with_signers};
use bomcad_docs_pdf::quality_reports::{
    NcrQuarantineInfo, render_ncr_report_pdf_with_quarantine,
};
use bomcad_docs_pdf::{
    Capa8dReportPdfDoc, EcoApprovalSignoff, EcoBomDeltaLine, EcoChecklistEntry, EcoImpactSummary,
    EcoReleasePacketDoc, EcoRoutingDeltaLine, NcrReportPdfDoc, render_capa_8d_pdf,
};
use bomcad_ecm::impact::compute_special_order_eco_impact;
use bomcad_ecm::redlines::{DrawingRedlineRecord, replay_file_redlines};
use bomcad_erp_core::{CompanyCode, Currency, EventFilter, EventStore, PartId, Revision};
use bomcad_master::eco_workflows::{
    EcoWorkflowChecklistTemplate, EcoWorkflowSnapshot, EcoWorkflowStage,
    ensure_default_eco_workflows,
};
use bomcad_master::{
    CompanyRecord, CustomerRecord, EcoRecord, ItemRecord, ListQuery, MasterStore,
    PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::{CadFitRunRow, EcoWorkflowRow, TenantDb, TenantFileRow};
use bomcad_quality::service::hydrate_quality_engine;
use bomcad_quality::{CapaId, NcrId};
use rust_decimal::Decimal;
use serde_json::Value;

use crate::{
    DocsCaller, DocsError, DocsResult, HydratedPdfQuery, PdfArtifact, company_branding_from_master,
    is_placeholder_owner, pdf_artifact, plant_name, resolve_actor_id_label,
    resolve_actor_id_label_opt,
    resolve_and_enforce_read, resolve_department_display_name,
};

fn format_signed_currency(raw: &str, currency: Currency) -> String {
    let trimmed = raw.trim();
    if let Ok(val) = Decimal::from_str(trimmed) {
        let rounded = val.round_dp(currency.minor_units());
        let sign = if rounded > Decimal::ZERO {
            "+"
        } else if rounded < Decimal::ZERO {
            "-"
        } else {
            ""
        };
        let abs = rounded.abs();
        if currency == Currency::USD {
            format!("{sign}${abs:.2}")
        } else {
            format!("{sign}{abs:.2} {currency}")
        }
    } else if trimmed.is_empty() {
        if currency == Currency::USD {
            "$0.00".to_string()
        } else {
            format!("0.00 {currency}")
        }
    } else {
        trimmed.to_string()
    }
}

fn resolve_eco_drafted_by(
    caller: DocsCaller<'_>,
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
    recorded_drafter: Option<&str>,
) -> Option<String> {
    if let Some(raw) = recorded_drafter
        && let Some(resolved) = resolve_actor_id_label_opt(caller, raw)
    {
        return Some(resolved);
    }
    if let Ok(mut events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        aggregate_id: Some(eco_id.to_string()),
        event_type: Some("eco.created".to_string()),
        ..Default::default()
    }) {
        events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        for ev in events {
            let raw = ev
                .payload
                .get("drafted_by")
                .and_then(Value::as_str)
                .unwrap_or(&ev.actor_id);
            if let Some(resolved) = resolve_actor_id_label_opt(caller, raw) {
                return Some(resolved);
            }
        }
    }
    None
}

fn format_eco_stage_roles(roles: &[String]) -> String {
    let mut labels: Vec<String> = Vec::new();
    for raw in roles {
        let label = match raw.trim().to_ascii_lowercase().as_str() {
            "engineer" | "engineering" => "Engineering".to_string(),
            "quality" | "quality_inspector" | "qa" => "Quality".to_string(),
            "manufacturing" | "operations" => "Manufacturing".to_string(),
            "planner" => "Planner".to_string(),
            "shop_floor_operator" | "shop_floor" => "Shop Floor".to_string(),
            "warehouse_operator" | "warehouse" => "Warehouse".to_string(),
            "accountant" | "finance" => "Finance".to_string(),
            "buyer" | "purchasing" | "procurement" => "Procurement".to_string(),
            "sales_rep" | "sales" => "Sales".to_string(),
            "admin" => "Admin".to_string(),
            "" => continue,
            other => other
                .split(['_', '-'])
                .filter(|w| !w.is_empty())
                .map(|w| {
                    let mut chars = w.chars();
                    match chars.next() {
                        Some(first) => {
                            format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                        }
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    if labels.is_empty() {
        "CCB".to_string()
    } else {
        labels.join(" / ")
    }
}

fn parse_eco_workflow_stages_and_checklist(
    row: &EcoWorkflowRow,
) -> (Vec<EcoWorkflowStage>, Vec<EcoWorkflowChecklistTemplate>) {
    let trimmed = row.stages_json.trim();
    let stages = if trimmed.starts_with('{') {
        serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|v| v.get("stages").cloned())
            .and_then(|s| serde_json::from_value::<Vec<EcoWorkflowStage>>(s).ok())
            .unwrap_or_default()
    } else {
        serde_json::from_str::<Vec<EcoWorkflowStage>>(trimmed).unwrap_or_default()
    };

    let checklist = if let Ok(typed) =
        serde_json::from_str::<Vec<EcoWorkflowChecklistTemplate>>(&row.required_checklist_json)
    {
        typed
    } else if let Ok(labels) = serde_json::from_str::<Vec<String>>(&row.required_checklist_json) {
        labels
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|label| EcoWorkflowChecklistTemplate {
                label,
                required: true,
                linked_rule_id: None,
            })
            .collect()
    } else {
        Vec::new()
    };

    (stages, checklist)
}

fn resolve_eco_packet_workflow_definition(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> (Vec<EcoWorkflowStage>, Vec<EcoWorkflowChecklistTemplate>) {
    if let Ok(mut events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        aggregate_id: Some(eco.eco_id.clone()),
        event_type: Some("eco.workflow_snapshot_captured".to_string()),
        ..Default::default()
    }) {
        events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        let latest = events
            .into_iter()
            .filter_map(|ev| serde_json::from_value::<EcoWorkflowSnapshot>(ev.payload).ok())
            .next_back();
        if let Some(snap) = latest {
            let matches_requested = eco
                .workflow_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|wf_id| wf_id == snap.workflow_id);
            if matches_requested {
                return (snap.stages, snap.required_checklist);
            }
        }
    }

    if let Some(wf_id) = eco
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Ok(Some(wf)) = db.get_eco_workflow(wf_id)
        && wf.company == *company
    {
        return parse_eco_workflow_stages_and_checklist(&wf);
    }

    let workflows = match db.list_eco_workflows(company, None) {
        Ok(list) if !list.is_empty() => list,
        _ => ensure_default_eco_workflows(db, company).unwrap_or_default(),
    };
    let chosen = eco
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|wf_id| workflows.iter().find(|w| w.workflow_id == wf_id))
        .or_else(|| {
            eco.lane
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|lane| workflows.iter().find(|w| w.lane.eq_ignore_ascii_case(lane)))
        })
        .or_else(|| workflows.iter().find(|w| w.is_default))
        .or_else(|| workflows.first());

    match chosen {
        Some(row) => parse_eco_workflow_stages_and_checklist(row),
        None => (Vec::new(), Vec::new()),
    }
}

fn format_signer_with_date(name: &str, raw_ts: &str) -> String {
    let date_prefix: String = raw_ts.trim().chars().take(10).collect();
    if date_prefix.len() == 10 && date_prefix.chars().nth(4) == Some('-') {
        format!("{name} ({date_prefix})")
    } else {
        name.to_string()
    }
}

fn resolve_eco_packet_signers(
    caller: DocsCaller<'_>,
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    approvals: &[EcoApprovalSignoff],
) -> EcoPacketSigners {
    let mut ccb_chair = approvals
        .iter()
        .rev()
        .find(|a| {
            let dec = a.decision.trim().replace('_', " ").to_ascii_uppercase();
            let rev = a.reviewer.trim();
            matches!(dec.as_str(), "APPROVED" | "APPROVE" | "SIGNED")
                && !rev.is_empty()
                && rev != "-"
                && !is_placeholder_owner(rev)
        })
        .map(|a| format_signer_with_date(a.reviewer.trim(), &a.timestamp));

    let mut document_control: Option<String> = None;
    if let Ok(mut events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        aggregate_id: Some(eco.eco_id.clone()),
        ..Default::default()
    }) {
        events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        if ccb_chair.is_none() {
            for ev in events.iter().rev() {
                if ev.event_type == "eco.approved" {
                    let raw = ev
                        .payload
                        .get("approved_by")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.actor_id);
                    if let Some(name) = resolve_actor_id_label_opt(caller, raw) {
                        ccb_chair = Some(format!("{name} ({})", ev.occurred_at.format("%Y-%m-%d")));
                        break;
                    }
                }
            }
        }
        for ev in events.iter().rev() {
            if matches!(ev.event_type.as_str(), "eco.implemented" | "eco.released") {
                let raw = ev
                    .payload
                    .get("implemented_by")
                    .or_else(|| ev.payload.get("released_by"))
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.actor_id);
                if let Some(name) = resolve_actor_id_label_opt(caller, raw) {
                    document_control =
                        Some(format!("{name} ({})", ev.occurred_at.format("%Y-%m-%d")));
                    break;
                }
            }
        }
    }

    if document_control.is_none()
        && matches!(
            eco.status.trim().to_ascii_lowercase().as_str(),
            "implemented" | "released"
        )
        && let Some(ref chair) = ccb_chair
    {
        document_control = Some(chair.clone());
    }

    EcoPacketSigners {
        ccb_chair,
        document_control,
    }
}

pub fn render_eco_packet(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    eco_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;

    let eco_row = db
        .get_eco(eco_id.trim())?
        .filter(|r| r.company == company)
        .ok_or_else(|| DocsError::NotFound(format!("ECO '{eco_id}' not found")))?;

    let eco_rec: Option<EcoRecord> = serde_json::from_str(&eco_row.payload_json).ok();

    let part_id = eco_rec
        .as_ref()
        .map(|e| e.part_id.as_str().to_string())
        .unwrap_or_else(|| eco_row.part_id.clone());
    let from_rev = eco_rec
        .as_ref()
        .map(|e| e.from_rev.as_str().to_string())
        .unwrap_or_else(|| eco_row.from_rev.clone());
    let to_rev = eco_rec
        .as_ref()
        .map(|e| e.to_rev.as_str().to_string())
        .unwrap_or_else(|| eco_row.to_rev.clone());
    let title = eco_rec
        .as_ref()
        .map(|e| e.title.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| eco_row.title.clone());
    let status = eco_rec
        .as_ref()
        .map(|e| e.status.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| eco_row.status.clone());
    let reason = eco_rec
        .as_ref()
        .and_then(|e| e.reason.clone())
        .unwrap_or_default();
    let priority = eco_rec
        .as_ref()
        .and_then(|e| e.priority.clone())
        .unwrap_or_else(|| "normal".to_string());

    let mut affected_set: BTreeSet<String> = BTreeSet::new();
    affected_set.insert(part_id.clone());

    let bom_deltas: Vec<EcoBomDeltaLine> = eco_rec
        .as_ref()
        .map(|e| {
            e.bom_changes
                .iter()
                .map(|c| {
                    affected_set.insert(c.part_id.as_str().to_string());
                    if let Some(ref rep) = c.replacement_part_id {
                        affected_set.insert(rep.as_str().to_string());
                    }
                    EcoBomDeltaLine {
                        action: c.action.clone(),
                        part_id: c.part_id.as_str().to_string(),
                        replacement_part_id: c
                            .replacement_part_id
                            .as_ref()
                            .map(|p| p.as_str().to_string()),
                        qty_per: c.qty_per,
                        unit: c.unit.map(|u| u.code().to_string()),
                        note: c.note.clone(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let routing_deltas: Vec<EcoRoutingDeltaLine> = eco_rec
        .as_ref()
        .map(|e| {
            e.routing_changes
                .iter()
                .map(|r| EcoRoutingDeltaLine {
                    action: r.action.clone(),
                    seq: r.seq,
                    op_name: r.op_name.clone(),
                    work_center: r.work_center.clone(),
                    setup_min: r.setup_min,
                    run_min_per_unit: r.run_min_per_unit,
                    note: r.note.clone().or_else(|| r.instructions.clone()),
                })
                .collect()
        })
        .unwrap_or_default();

    let mut open_wo_set: BTreeSet<String> = BTreeSet::new();
    if let Some(ref e) = eco_rec {
        for wo in &e.held_work_orders {
            if !wo.trim().is_empty() {
                open_wo_set.insert(wo.trim().to_string());
            }
        }
    }
    let mut open_po_set: BTreeSet<String> = BTreeSet::new();
    let _ = db.with_reader(|conn| {
        if let Ok(wo_page) = MasterStore::list::<WorkOrderRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        ) {
            for snap in wo_page.items {
                let wo = snap.data;
                if matches!(
                    wo.status,
                    MasterWorkOrderStatus::Completed
                        | MasterWorkOrderStatus::Closed
                        | MasterWorkOrderStatus::Cancelled
                ) {
                    continue;
                }
                let touches = affected_set.contains(wo.item_id.as_str())
                    || wo
                        .components
                        .iter()
                        .any(|c| affected_set.contains(c.part_id.as_str()));
                if touches {
                    open_wo_set.insert(wo.id);
                }
            }
        }
        if let Ok(po_page) = MasterStore::list::<PurchaseOrderRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                include_archived: false,
                limit: Some(500),
                ..Default::default()
            },
        ) {
            for snap in po_page.items {
                let po = snap.data;
                if matches!(
                    po.status,
                    PurchaseOrderStatus::Received
                        | PurchaseOrderStatus::Closed
                        | PurchaseOrderStatus::Cancelled
                ) {
                    continue;
                }
                if po
                    .lines
                    .iter()
                    .any(|l| affected_set.contains(l.item_id.as_str()))
                {
                    open_po_set.insert(po.id);
                }
            }
        }
        Ok(())
    });

    let effective_eco = eco_rec.clone().unwrap_or_else(|| EcoRecord {
        eco_id: eco_row.eco_id.clone(),
        company: company.clone(),
        part_id: PartId::new(&part_id),
        from_rev: Revision::new(&from_rev),
        to_rev: Revision::new(&to_rev),
        title: title.clone(),
        reason: (!reason.is_empty()).then(|| reason.clone()),
        status: status.clone(),
        process_kind: eco_row.process_kind.clone(),
        before_file_id: eco_row.before_file_id.clone(),
        after_file_id: eco_row.after_file_id.clone(),
        affected_op_seq: None,
        held_work_orders: Vec::new(),
        stale_nc_programs: Vec::new(),
        bom_changes: Vec::new(),
        effective_date: None,
        routing_changes: Vec::new(),
        sales_order_id: None,
        customer_id: None,
        wbs_id: None,
        source_ncr_id: None,
        source_capa_id: None,
        workflow_id: None,
        lane: None,
        priority: Some(priority.clone()),
        assignee: None,
        due_date: None,
        external_issue_key: None,
        drafted_by: None,
        rejected_reason: None,
        changes_requested_note: None,
        created_at: Some(eco_row.created_at.clone()),
    });

    let (mut configured_stages, configured_checklist) =
        resolve_eco_packet_workflow_definition(db, &company, &effective_eco);
    configured_stages.sort_by(|a, b| a.order.cmp(&b.order).then(a.stage_id.cmp(&b.stage_id)));

    let recorded_signoffs = db
        .list_eco_signoffs(&company, &eco_row.eco_id)
        .unwrap_or_default();
    let mut used_signoff_ids: BTreeSet<String> = BTreeSet::new();
    let mut approvals: Vec<EcoApprovalSignoff> = Vec::new();
    let is_draft_eco = effective_eco.status.trim().eq_ignore_ascii_case("draft");

    for stage in &configured_stages {
        let mut stage_matched = false;
        for s in &recorded_signoffs {
            let matches_stage = s.stage_id == stage.stage_id
                || s.stage_name.trim().eq_ignore_ascii_case(stage.name.trim());
            if matches_stage {
                stage_matched = true;
                used_signoff_ids.insert(s.id.clone());
                let raw_reviewer = if !is_placeholder_owner(&s.actor_name) {
                    s.actor_name.as_str()
                } else if !is_placeholder_owner(&s.actor_id) {
                    s.actor_id.as_str()
                } else {
                    ""
                };
                let reviewer = if raw_reviewer.is_empty() {
                    "CCB Reviewer".to_string()
                } else {
                    resolve_actor_id_label(caller, raw_reviewer, "CCB Reviewer")
                };
                approvals.push(EcoApprovalSignoff {
                    stage_name: s.stage_name.clone(),
                    role: if s.role.trim().is_empty() {
                        format_eco_stage_roles(&stage.roles)
                    } else {
                        s.role.clone()
                    },
                    reviewer,
                    decision: s.decision.clone(),
                    timestamp: s.created_at.clone(),
                    comment: s.comment.clone(),
                });
            }
        }
        if !stage_matched {
            approvals.push(EcoApprovalSignoff {
                stage_name: stage.name.clone(),
                role: format_eco_stage_roles(&stage.roles),
                reviewer: "-".to_string(),
                decision: "pending".to_string(),
                timestamp: "-".to_string(),
                comment: Some(if is_draft_eco {
                    "Required upon submission".to_string()
                } else {
                    "Awaiting CCB review".to_string()
                }),
            });
        }
    }
    for s in recorded_signoffs {
        if used_signoff_ids.contains(&s.id) {
            continue;
        }
        let raw_reviewer = if !is_placeholder_owner(&s.actor_name) {
            s.actor_name.as_str()
        } else if !is_placeholder_owner(&s.actor_id) {
            s.actor_id.as_str()
        } else {
            ""
        };
        let reviewer = if raw_reviewer.is_empty() {
            "CCB Reviewer".to_string()
        } else {
            resolve_actor_id_label(caller, raw_reviewer, "CCB Reviewer")
        };
        approvals.push(EcoApprovalSignoff {
            stage_name: s.stage_name,
            role: s.role,
            reviewer,
            decision: s.decision,
            timestamp: s.created_at,
            comment: s.comment,
        });
    }

    let mut checklist: Vec<EcoChecklistEntry> = db
        .list_eco_checklist_items(&company, &eco_row.eco_id)
        .unwrap_or_default()
        .into_iter()
        .map(|c| EcoChecklistEntry {
            label: c.label,
            required: c.required,
            completed: c.completed,
            completed_by: c
                .completed_by
                .filter(|s| !is_placeholder_owner(s))
                .map(|s| resolve_actor_id_label(caller, &s, "Engineering")),
            completed_at: c.completed_at,
        })
        .collect();
    let mut seen_checklist_labels: BTreeSet<String> = checklist
        .iter()
        .map(|c| c.label.trim().to_ascii_lowercase())
        .collect();
    for tmpl in configured_checklist {
        let key = tmpl.label.trim().to_ascii_lowercase();
        if !key.is_empty() && seen_checklist_labels.insert(key) {
            checklist.push(EcoChecklistEntry {
                label: tmpl.label,
                required: tmpl.required,
                completed: false,
                completed_by: None,
                completed_at: None,
            });
        }
    }

    let packet_signers =
        resolve_eco_packet_signers(caller, db, &company, &effective_eco, &approvals);
    let branding = company_branding_from_master(db, &company)?;
    let base_currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|s| s.data.base_currency))
        })
        .ok()
        .flatten()
        .unwrap_or(Currency::USD);

    let drafted_by = resolve_eco_drafted_by(
        caller,
        db,
        &company,
        &eco_row.eco_id,
        effective_eco.drafted_by.as_deref(),
    );

    let actor_display = |actor_id: &str, fallback: Option<&str>| -> String {
        if let Some(resolved) = resolve_actor_id_label_opt(caller, actor_id) {
            return resolved;
        }
        fallback
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(actor_id)
            .to_string()
    };

    let stale_nc = effective_eco.stale_nc_programs.clone();
    let mut packet_notes: Vec<String> = Vec::new();
    let mut cost_impact_summary: Option<String> = None;
    let mut schedule_impact_summary: Option<String> = None;
    let mut seen_impacted_so_ids: BTreeSet<String> = BTreeSet::new();

    if let Ok(impact_val) =
        compute_special_order_eco_impact(db, &company, &effective_eco, &actor_display)
    {
        if let Some(parts) = impact_val.get("affected_part_ids").and_then(Value::as_array) {
            for p in parts.iter().filter_map(Value::as_str) {
                if !p.trim().is_empty() {
                    affected_set.insert(p.trim().to_string());
                }
            }
        }
        let mat_unit = format_signed_currency(
            impact_val
                .get("material_cost_delta_per_unit")
                .and_then(Value::as_str)
                .unwrap_or("0.00"),
            base_currency,
        );
        let labor_unit = format_signed_currency(
            impact_val
                .get("labor_cost_delta_per_unit")
                .and_then(Value::as_str)
                .unwrap_or("0.00"),
            base_currency,
        );
        let setup_batch = format_signed_currency(
            impact_val
                .get("setup_cost_delta_per_batch")
                .and_then(Value::as_str)
                .unwrap_or("0.00"),
            base_currency,
        );
        let total_cost_orders = format_signed_currency(
            impact_val
                .get("total_cost_delta_across_orders")
                .and_then(Value::as_str)
                .unwrap_or("0.00"),
            base_currency,
        );
        let total_margin_orders = format_signed_currency(
            impact_val
                .get("total_margin_delta_across_orders")
                .and_then(Value::as_str)
                .unwrap_or("0.00"),
            base_currency,
        );
        let total_impacted_sos = impact_val
            .get("total_impacted_sales_orders")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_special_orders = impact_val
            .get("total_special_orders")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let max_slip = impact_val
            .get("max_delivery_slip_days")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let est_slip = impact_val
            .get("estimated_slip_days")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mat_lt_days = impact_val
            .get("material_lead_time_delta_days")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let routing_days = impact_val
            .get("routing_schedule_delta_days")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let slip_days = max_slip.max(est_slip);

        cost_impact_summary = Some(format!(
            "Material {mat_unit}/unit · Labor {labor_unit}/unit · Setup {setup_batch}/batch · Total Cost Delta ({total_impacted_sos} SO): {total_cost_orders} · Margin Delta: {total_margin_orders}"
        ));

        if let Some(impacted_arr) = impact_val
            .get("impacted_sales_orders")
            .and_then(Value::as_array)
        {
            for entry in impacted_arr.iter().take(8) {
                let so_id_s = entry
                    .get("sales_order_id")
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                seen_impacted_so_ids.insert(so_id_s.to_string());
                if let Some(wo_arr) = entry.get("linked_work_order_ids").and_then(Value::as_array) {
                    for wo_id_s in wo_arr.iter().filter_map(Value::as_str) {
                        if !wo_id_s.trim().is_empty() {
                            open_wo_set.insert(wo_id_s.trim().to_string());
                        }
                    }
                }
                let cust_id = entry
                    .get("customer_id")
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                let cust_name = entry
                    .get("customer_name")
                    .and_then(Value::as_str)
                    .unwrap_or(cust_id);
                let qty = entry
                    .get("impacted_qty")
                    .and_then(Value::as_str)
                    .unwrap_or("0");
                let requested = entry.get("requested_date").and_then(Value::as_str);
                let projected = entry
                    .get("revised_projected_ship_date")
                    .and_then(Value::as_str);
                let so_slip = entry
                    .get("delivery_slip_days")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let so_cost = format_signed_currency(
                    entry
                        .get("total_cost_delta")
                        .and_then(Value::as_str)
                        .unwrap_or("0.00"),
                    base_currency,
                );
                let so_margin = format_signed_currency(
                    entry
                        .get("margin_delta")
                        .and_then(Value::as_str)
                        .unwrap_or("0.00"),
                    base_currency,
                );
                let order_kind = if entry
                    .get("is_special_order")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    "Special Order"
                } else {
                    "Sales Order"
                };
                let dates = match (requested, projected) {
                    (Some(req), Some(proj)) if proj != req => {
                        format!(" · Requested {req} \u{2013} Projected {proj} (+{so_slip}d)")
                    }
                    (Some(req), _) => format!(" · Requested {req}"),
                    (None, Some(proj)) => format!(" · Projected {proj}"),
                    (None, None) => String::new(),
                };
                packet_notes.push(format!(
                    "Impacted {order_kind} {so_id_s}: Customer {cust_name} ({cust_id}) · Qty {qty}{dates} · Cost Delta {so_cost} · Margin Delta {so_margin}"
                ));
            }
        }

        schedule_impact_summary = Some(format!(
            "Max Delivery Slip: {slip_days} day(s) (Material LT +{mat_lt_days}d, Routing +{routing_days}d) · {} open WO(s), {} open PO(s), {total_impacted_sos} impacted SO(s) ({total_special_orders} special-order), {} stale NC program(s).",
            open_wo_set.len(),
            open_po_set.len(),
            stale_nc.len()
        ));
    }

    if let Some(ref linked_so_id) = effective_eco.sales_order_id {
        let trimmed_so = linked_so_id.trim();
        if !trimmed_so.is_empty() && !seen_impacted_so_ids.contains(trimmed_so) {
            let so_opt = db
                .with_reader(|conn| {
                    Ok(MasterStore::get::<SalesOrderRecord>(conn, trimmed_so)?
                        .filter(|s| s.data.company == company)
                        .map(|s| s.data))
                })
                .ok()
                .flatten();
            let cust_id = effective_eco
                .customer_id
                .as_deref()
                .or_else(|| so_opt.as_ref().map(|s| s.customer_id.as_str()))
                .unwrap_or("-");
            let cust_name = db
                .with_reader(|conn| {
                    Ok(MasterStore::get::<CustomerRecord>(conn, cust_id)?
                        .filter(|s| s.data.company == company)
                        .map(|s| s.data.name))
                })
                .ok()
                .flatten()
                .unwrap_or_else(|| cust_id.to_string());
            let requested = so_opt
                .as_ref()
                .and_then(|s| s.requested_date)
                .map(|d| format!(" · Requested {d}"))
                .unwrap_or_default();
            packet_notes.push(format!(
                "Linked Customer Special Order {trimmed_so}: Customer {cust_name} ({cust_id}){requested}"
            ));
        }
    }

    let before_file_id = effective_eco
        .before_file_id
        .as_deref()
        .or(eco_row.before_file_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let after_file_id = effective_eco
        .after_file_id
        .as_deref()
        .or(eco_row.after_file_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let before_file = before_file_id
        .as_deref()
        .and_then(|fid| db.get_tenant_file(fid).ok().flatten())
        .filter(|f| f.company == company);
    let after_file = after_file_id
        .as_deref()
        .and_then(|fid| db.get_tenant_file(fid).ok().flatten())
        .filter(|f| f.company == company);

    let mut redline_file_ids: BTreeSet<String> = BTreeSet::new();
    let mut linked_files_by_id: BTreeMap<String, TenantFileRow> = BTreeMap::new();
    if let Some(ref fid) = before_file_id {
        redline_file_ids.insert(fid.clone());
    }
    if let Some(ref fid) = after_file_id {
        redline_file_ids.insert(fid.clone());
    }
    if let Some(ref f) = before_file {
        linked_files_by_id.insert(f.file_id.clone(), f.clone());
    }
    if let Some(ref f) = after_file {
        linked_files_by_id.insert(f.file_id.clone(), f.clone());
    }
    if let Ok(part_files) = db.list_files(&company, Some(part_id.as_str())) {
        for f in part_files {
            redline_file_ids.insert(f.file_id.clone());
            linked_files_by_id.insert(f.file_id.clone(), f);
        }
    }
    if let Ok(all_files) = db.list_files(&company, None) {
        for f in all_files {
            if f.eco_id.as_deref() == Some(eco_row.eco_id.as_str())
                || (f
                    .linked_entity_kind
                    .as_deref()
                    .is_some_and(|k| k.trim().eq_ignore_ascii_case("eco"))
                    && f.linked_entity_id.as_deref() == Some(eco_row.eco_id.as_str()))
            {
                redline_file_ids.insert(f.file_id.clone());
                linked_files_by_id.insert(f.file_id.clone(), f);
            }
        }
    }
    let drawing_pdf_file_ids = filter_2d_drawing_pdf_ids(linked_files_by_id.values());

    let mut seen_redline_ids: BTreeSet<String> = BTreeSet::new();
    let mut redlines: Vec<DrawingRedlineRecord> = Vec::new();
    for fid in &redline_file_ids {
        if let Ok(file_redlines) = replay_file_redlines(db, &company, fid, &actor_display) {
            for r in file_redlines {
                if seen_redline_ids.insert(r.redline_id.clone()) {
                    redlines.push(r);
                }
            }
        }
    }
    if !redlines.is_empty() {
        let open_redlines = redlines
            .iter()
            .filter(|r| {
                !r.status.eq_ignore_ascii_case("resolved")
                    && !r.status.eq_ignore_ascii_case("closed")
            })
            .count();
        let resolved_redlines = redlines.len() - open_redlines;
        let drawing_scope = if !drawing_pdf_file_ids.is_empty() {
            format!(
                " across {} linked 2D drawing file(s)",
                drawing_pdf_file_ids.len()
            )
        } else {
            String::new()
        };
        packet_notes.push(format!(
            "2D Drawing Redlines: {} recorded ({} open, {} resolved){drawing_scope}:",
            redlines.len(),
            open_redlines,
            resolved_redlines
        ));
        redlines.sort_by(|a, b| {
            let a_open = !a.status.eq_ignore_ascii_case("resolved")
                && !a.status.eq_ignore_ascii_case("closed");
            let b_open = !b.status.eq_ignore_ascii_case("resolved")
                && !b.status.eq_ignore_ascii_case("closed");
            let a_eco = a.eco_id.as_deref() == Some(eco_row.eco_id.as_str());
            let b_eco = b.eco_id.as_deref() == Some(eco_row.eco_id.as_str());
            b_eco
                .cmp(&a_eco)
                .then(b_open.cmp(&a_open))
                .then(a.page.cmp(&b.page))
                .then(a.created_at.cmp(&b.created_at))
        });
        for r in redlines.iter().take(6) {
            let tag = r
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(r.kind.as_str());
            let body = r.text.trim();
            let eco_tag = r
                .eco_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|e| format!(" [{e}]"))
                .unwrap_or_default();
            let resolved_by = r
                .resolved_by_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|n| format!(" (resolved by {n})"))
                .unwrap_or_default();
            packet_notes.push(format!(
                "  - [{} · p.{} · {}] {}: {} — {}{}{}",
                r.status.to_ascii_uppercase(),
                r.page,
                tag,
                r.file_id,
                if body.is_empty() { "-" } else { body },
                r.author_name,
                resolved_by,
                eco_tag
            ));
        }
    } else if !drawing_pdf_file_ids.is_empty() {
        packet_notes.push(format!(
            "2D Drawing Redlines: 0 recorded across {} linked 2D drawing file(s).",
            drawing_pdf_file_ids.len()
        ));
    }

    if before_file.is_some() || after_file.is_some() {
        let fmt_file_meta = |opt: Option<&TenantFileRow>, fallback_id: Option<&str>| -> String {
            match opt {
                Some(f) => {
                    let rev = f
                        .revision
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("-");
                    let sha_short: String = f.sha256.chars().take(10).collect();
                    format!(
                        "{} (Rev {rev}, {}, {} B, sha {sha_short})",
                        f.filename, f.pdm_state, f.size_bytes
                    )
                }
                None => fallback_id.unwrap_or("None").to_string(),
            }
        };
        let size_delta = match (&before_file, &after_file) {
            (Some(b), Some(a)) => {
                let diff = a.size_bytes as i64 - b.size_bytes as i64;
                format!(" · Size Delta: {diff:+} B")
            }
            _ => String::new(),
        };
        packet_notes.push(format!(
            "3D / CAD Revision Delta: Before {} vs After {}{size_delta}",
            fmt_file_meta(before_file.as_ref(), before_file_id.as_deref()),
            fmt_file_meta(after_file.as_ref(), after_file_id.as_deref())
        ));
    }

    let mut fit_runs_by_id: BTreeMap<String, CadFitRunRow> = BTreeMap::new();
    if let Ok(runs) = db.list_cad_fit_runs(&company, Some(part_id.as_str()), None) {
        for r in runs {
            fit_runs_by_id.insert(r.run_id.clone(), r);
        }
    }
    for fid in [&before_file_id, &after_file_id].into_iter().flatten() {
        if let Ok(runs) = db.list_cad_fit_runs(&company, None, Some(fid.as_str())) {
            for r in runs {
                fit_runs_by_id.insert(r.run_id.clone(), r);
            }
        }
    }
    let mut fit_runs: Vec<CadFitRunRow> = fit_runs_by_id.into_values().collect();
    fit_runs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.run_id.cmp(&a.run_id)));

    if !fit_runs.is_empty() {
        let before_run = before_file_id
            .as_deref()
            .and_then(|fid| fit_runs.iter().find(|r| r.file_id == fid));
        let after_run = after_file_id
            .as_deref()
            .and_then(|fid| fit_runs.iter().find(|r| r.file_id == fid));
        if let (Some(br), Some(ar)) = (before_run, after_run) {
            packet_notes.push(format!(
                "3D Compare Verdict Delta: Before ({}) {} \u{2013} After ({}) {}",
                br.file_id,
                br.verdict.to_ascii_uppercase(),
                ar.file_id,
                ar.verdict.to_ascii_uppercase()
            ));
        }

        let latest_clash = fit_runs.iter().find(|r| {
            serde_json::from_str::<Value>(&r.results_json)
                .ok()
                .and_then(|v| {
                    v.get("kind")
                        .and_then(Value::as_str)
                        .map(|k| k == "clash_scan")
                })
                .unwrap_or(false)
        });
        let latest_rules = fit_runs.iter().find(|r| {
            serde_json::from_str::<Value>(&r.results_json)
                .ok()
                .and_then(|v| {
                    v.get("kind")
                        .and_then(Value::as_str)
                        .map(|k| k == "fit_rules_run")
                })
                .unwrap_or(false)
        });
        let mut summarized_any = false;
        if let Some(run) = latest_clash {
            summarized_any = true;
            let parsed = serde_json::from_str::<Value>(&run.results_json).unwrap_or(Value::Null);
            let clashes = parsed.get("clash_count").and_then(Value::as_u64).unwrap_or(0);
            let tight = parsed.get("tight_count").and_then(Value::as_u64).unwrap_or(0);
            let pairs = parsed
                .get("pairs_checked")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let min_clr = parsed
                .get("min_clearance_mm")
                .and_then(Value::as_f64)
                .map(|v| format!("{v:.3} mm"))
                .unwrap_or_else(|| "N/A".to_string());
            let date_short: String = run.created_at.chars().take(10).collect();
            packet_notes.push(format!(
                "3D Clearance / Clash Verification ({} · {} · {date_short}): {clashes} clash(es), {tight} tight clearance(s), min clearance {min_clr} across {pairs} pair(s) checked.",
                run.run_id,
                run.verdict.to_ascii_uppercase()
            ));
        }
        if let Some(run) = latest_rules {
            summarized_any = true;
            let parsed = serde_json::from_str::<Value>(&run.results_json).unwrap_or(Value::Null);
            let eval = parsed
                .get("rules_evaluated")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let passed = parsed
                .get("passed_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let failed = parsed
                .get("failed_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let date_short: String = run.created_at.chars().take(10).collect();
            packet_notes.push(format!(
                "3D Fit-Rule Verification ({} · {} · {date_short}): {passed}/{eval} rule(s) passed ({failed} failed).",
                run.run_id,
                run.verdict.to_ascii_uppercase()
            ));
        }
        if !summarized_any && let Some(run) = fit_runs.first() {
            let date_short: String = run.created_at.chars().take(10).collect();
            packet_notes.push(format!(
                "3D Fit Verification ({} · {} · {date_short}): file {}.",
                run.run_id,
                run.verdict.to_ascii_uppercase(),
                run.file_id
            ));
        }
    }

    let open_wos: Vec<String> = open_wo_set.into_iter().collect();
    let open_pos: Vec<String> = open_po_set.into_iter().collect();
    if schedule_impact_summary.is_none() {
        schedule_impact_summary = Some(format!(
            "{} open work order(s), {} open purchase order(s), {} NC program(s) flagged for review.",
            open_wos.len(),
            open_pos.len(),
            stale_nc.len()
        ));
    }

    let doc = EcoReleasePacketDoc {
        eco_id: eco_row.eco_id.clone(),
        branding,
        title,
        reason,
        priority,
        status,
        part_id,
        from_rev,
        to_rev,
        effective_date: effective_eco.effective_date,
        affected_parts: affected_set.into_iter().collect(),
        bom_deltas,
        routing_deltas,
        impact: EcoImpactSummary {
            open_work_orders: open_wos,
            open_purchase_orders: open_pos,
            stale_nc_programs: stale_nc,
            cost_impact_summary,
            schedule_impact_summary,
        },
        approvals,
        checklist,
        drafted_by,
        source_ncr_id: effective_eco.source_ncr_id,
        source_capa_id: effective_eco.source_capa_id,
        notes: packet_notes,
        page_size_a4: false,
    };

    let bytes = render_eco_release_packet_pdf_with_signers(&doc, Some(&packet_signers))
        .map_err(|e| DocsError::Validation(format!("ECO release packet PDF failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("eco-packet-{}", eco_row.eco_id)))
}

pub fn render_ncr_report(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    ncr_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;

    let qe = hydrate_quality_engine(db, &company, "docs-ncr")
        .map_err(|e| DocsError::Validation(e.to_string()))?;
    let mut ncr = qe
        .ncr(&NcrId::new(ncr_id.trim()))
        .filter(|n| n.company == company)
        .cloned()
        .ok_or_else(|| DocsError::NotFound(format!("NCR '{ncr_id}' not found")))?;

    if !caller.actor.can_access_scope(&company, Some(&ncr.plant)) {
        return Err(DocsError::Forbidden(
            "NCR plant is outside caller scope".into(),
        ));
    }

    let mut quarantine = NcrQuarantineInfo::default();
    if let Ok(mut meta_events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("ncr".to_string()),
        event_type: Some("qm.ncr_meta".to_string()),
        ..Default::default()
    }) {
        meta_events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        for ev in meta_events {
            let matches_ncr = ev.aggregate_id == ncr.id.as_str()
                || ev.payload.get("ncr_id").and_then(Value::as_str) == Some(ncr.id.as_str());
            if !matches_ncr {
                continue;
            }
            if ncr.work_order_id.is_none()
                && let Some(wo) = ev
                    .payload
                    .get("work_order_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                ncr.work_order_id = Some(wo.to_string());
            }
            if ev
                .payload
                .get("quarantined_in_stock_ledger")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                quarantine.quarantined_in_stock_ledger = true;
            }
            if let Some(status) = ev
                .payload
                .get("quarantine_status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                quarantine.quarantine_status = Some(status.to_string());
            }
            if let Some(warning) = ev
                .payload
                .get("quarantine_warning")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                quarantine.quarantine_warning = Some(warning.to_string());
            }
            if let Some(qty) = ev
                .payload
                .get("quarantined_qty")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                quarantine.quarantined_qty = Some(qty.to_string());
            }
            if let Some(val) = ev
                .payload
                .get("quarantined_value")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                quarantine.quarantined_value = Some(val.to_string());
            }
            if let Some(je) = ev
                .payload
                .get("gl_journal_entry_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                quarantine.gl_journal_entry_id = Some(je.to_string());
            }
            if ev
                .payload
                .get("quarantine_released")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                quarantine.quarantine_released = true;
            }
            if let Some(dje) = ev
                .payload
                .get("disposition_journal_entry_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                quarantine.disposition_journal_entry_id = Some(dje.to_string());
            }
        }
    }
    if quarantine.quarantine_status.is_none() {
        quarantine.quarantine_status = Some(if quarantine.quarantined_in_stock_ledger {
            "quarantined".to_string()
        } else {
            "not_in_stock".to_string()
        });
    }

    let part_name = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, ncr.part_id.as_str())?
                .filter(|s| s.data.company == company)
                .map(|s| s.data.name))
        })
        .ok()
        .flatten();

    let branding = company_branding_from_master(db, &company)?;
    let qa_fallback = resolve_department_display_name(caller, "Quality Assurance");
    ncr.opened_by = resolve_actor_id_label(caller, &ncr.opened_by, &qa_fallback);
    if let Some(ref mut disp) = ncr.disposition {
        disp.decided_by = resolve_actor_id_label(caller, &disp.decided_by, "MRB Chair");
        disp.concession_approver = disp
            .concession_approver
            .as_deref()
            .map(|a| resolve_actor_id_label(caller, a, "Engineering"));
    }

    let doc = NcrReportPdfDoc {
        branding,
        plant_name: plant_name(db, &ncr.plant),
        ncr,
        part_name,
        quarantine_gl_account: "1340 Quarantine Inventory".to_string(),
        notes: Vec::new(),
        page_size_a4: false,
    };
    let bytes = render_ncr_report_pdf_with_quarantine(&doc, Some(&quarantine))
        .map_err(|e| DocsError::Validation(format!("NCR report PDF failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("ncr-{}", ncr_id.trim())))
}

pub fn render_capa_8d(
    db: &TenantDb,
    caller: DocsCaller<'_>,
    capa_id: &str,
    query: &HydratedPdfQuery,
) -> DocsResult<PdfArtifact> {
    let company = resolve_and_enforce_read(db, caller, query.company.as_deref())?;

    let qe = hydrate_quality_engine(db, &company, "docs-capa")
        .map_err(|e| DocsError::Validation(e.to_string()))?;
    let mut capa = qe
        .capa(&CapaId::new(capa_id.trim()))
        .filter(|c| c.company == company)
        .cloned()
        .ok_or_else(|| DocsError::NotFound(format!("CAPA '{capa_id}' not found")))?;

    if !caller.actor.can_access_scope(&company, Some(&capa.plant)) {
        return Err(DocsError::Forbidden(
            "CAPA plant is outside caller scope".into(),
        ));
    }

    let mut meta_linked_eco: Option<String> = None;
    if let Ok(mut meta_events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("capa".to_string()),
        event_type: Some("qm.capa_meta".to_string()),
        ..Default::default()
    }) {
        meta_events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        for ev in meta_events {
            let matches_capa = ev.aggregate_id == capa.id.as_str()
                || ev.payload.get("capa_id").and_then(Value::as_str) == Some(capa.id.as_str());
            if matches_capa
                && let Some(raw_eco) = ev.payload.get("linked_eco_id").and_then(Value::as_str)
            {
                let trimmed = raw_eco.trim();
                meta_linked_eco = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
        }
    }
    if meta_linked_eco.is_none()
        && let Ok(ecos) = db.with_reader(|conn| MasterStore::list_ecos(conn, company.as_str()))
    {
        meta_linked_eco = ecos
            .iter()
            .find(|e| e.source_capa_id.as_deref() == Some(capa.id.as_str()))
            .or_else(|| {
                ecos.iter().find(|e| {
                    e.source_ncr_id
                        .as_deref()
                        .is_some_and(|nid| capa.ncr_ids.iter().any(|cn| cn.as_str() == nid))
                })
            })
            .map(|e| e.eco_id.clone());
    }
    if meta_linked_eco.is_none()
        && !capa.ncr_ids.is_empty()
        && let Ok(mut ncr_meta_events) = db.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("ncr".to_string()),
            event_type: Some("qm.ncr_meta".to_string()),
            ..Default::default()
        })
    {
        ncr_meta_events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));
        for ev in ncr_meta_events {
            let matches_ncr = capa.ncr_ids.iter().any(|cn| {
                ev.aggregate_id == cn.as_str()
                    || ev.payload.get("ncr_id").and_then(Value::as_str) == Some(cn.as_str())
            });
            if matches_ncr
                && let Some(eco) = ev
                    .payload
                    .get("linked_eco_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                meta_linked_eco = Some(eco.to_string());
            }
        }
    }

    let qa_fallback = "Quality Assurance";
    capa.opened_by = resolve_actor_id_label(caller, &capa.opened_by, qa_fallback);
    for action in &mut capa.corrective_actions {
        action.owner = resolve_actor_id_label(caller, &action.owner, qa_fallback);
        if action
            .linked_eco_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
            && meta_linked_eco.is_some()
        {
            action.linked_eco_id = meta_linked_eco.clone();
        }
    }
    if let Some(ref mut ver) = capa.verification {
        ver.verified_by = resolve_actor_id_label(caller, &ver.verified_by, qa_fallback);
    }

    let mut capa_notes = Vec::new();
    if let Some(ref eco_id) = meta_linked_eco {
        capa_notes.push(format!("Linked ECO: {eco_id}"));
    }

    let branding = company_branding_from_master(db, &company)?;
    let bytes = render_capa_8d_pdf(&Capa8dReportPdfDoc {
        branding,
        plant_name: plant_name(db, &capa.plant),
        capa,
        notes: capa_notes,
        page_size_a4: false,
    })
    .map_err(|e| DocsError::Validation(format!("8D CAPA PDF failed: {e}")))?;
    Ok(pdf_artifact(bytes, &format!("capa-8d-{}", capa_id.trim())))
}

fn is_2d_drawing_pdf(row: &TenantFileRow) -> bool {
    row.filename.trim().to_ascii_lowercase().ends_with(".pdf")
        || row.mime_type.trim().eq_ignore_ascii_case("application/pdf")
}

fn filter_2d_drawing_pdf_ids<'a>(
    files: impl IntoIterator<Item = &'a TenantFileRow>,
) -> BTreeSet<String> {
    files
        .into_iter()
        .filter(|f| is_2d_drawing_pdf(f))
        .map(|f| f.file_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::CompanyCode;
    use bomcad_platform_db::TenantFileRow;

    use super::{filter_2d_drawing_pdf_ids, format_eco_stage_roles};

    fn stub_file(file_id: &str, filename: &str, mime_type: &str) -> TenantFileRow {
        TenantFileRow {
            file_id: file_id.to_string(),
            company: CompanyCode::new("US01"),
            filename: filename.to_string(),
            mime_type: mime_type.to_string(),
            sha256: format!("sha-{file_id}"),
            size_bytes: 64,
            storage_rel_path: format!("files/{file_id}"),
            linked_entity_kind: Some("item".into()),
            linked_entity_id: Some("BRK-100".into()),
            uploaded_by: "eng-1".into(),
            created_at: "2026-06-01T00:00:00Z".into(),
            doc_number: None,
            revision: Some("B".into()),
            pdm_state: "released".into(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: None,
            eco_id: None,
        }
    }

    #[test]
    fn filter_2d_drawing_pdf_ids_counts_only_pdf_drawings() {
        let files = vec![
            stub_file("F-MESH", "BRK-100_RevB.mesh", "application/json"),
            stub_file("F-STEP", "BRK-100_RevB.step", "application/octet-stream"),
            stub_file("F-PDF-EXT", "BRK-100_RevB.PDF", "application/octet-stream"),
            stub_file("F-PDF-MIME", "BRK-100_Drawing", "application/pdf"),
            stub_file("F-NOTE", "notes.txt", "text/plain"),
        ];
        let ids = filter_2d_drawing_pdf_ids(files.iter());
        assert_eq!(ids.len(), 2);
        assert!(ids.contains("F-PDF-EXT"));
        assert!(ids.contains("F-PDF-MIME"));
        assert!(!ids.contains("F-MESH"));
        assert!(!ids.contains("F-STEP"));
    }

    #[test]
    fn format_eco_stage_roles_lists_all_configured_roles() {
        let mfg_roles = vec![
            "manufacturing".to_string(),
            "planner".to_string(),
            "shop_floor_operator".to_string(),
            "admin".to_string(),
        ];
        assert_eq!(
            format_eco_stage_roles(&mfg_roles),
            "Manufacturing / Planner / Shop Floor / Admin"
        );

        let eng_roles = vec!["engineer".to_string(), "admin".to_string()];
        assert_eq!(format_eco_stage_roles(&eng_roles), "Engineering / Admin");

        let cross_dept = vec![
            "quality".to_string(),
            "quality_inspector".to_string(),
            "buyer".to_string(),
            "accountant".to_string(),
            "sales_rep".to_string(),
            "warehouse_operator".to_string(),
            "tooling_lead".to_string(),
        ];
        assert_eq!(
            format_eco_stage_roles(&cross_dept),
            "Quality / Procurement / Finance / Sales / Warehouse / Tooling Lead"
        );

        assert_eq!(format_eco_stage_roles(&[]), "CCB");
    }
}
