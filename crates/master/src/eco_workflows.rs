//! Engineering Change Order (ECO) workflow templates, immutable snapshots, and comment helpers.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore};
use bomcad_platform_db::{EcoCommentRow, EcoWorkflowRow, TenantDb};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const ECO_WORKFLOW_WRITER_ID: &str = "eco-workflow";

fn default_workflow_version() -> u32 {
    1
}

fn default_stage_order() -> u32 {
    1
}

fn default_stage_mode() -> String {
    "parallel".to_string()
}

fn default_min_approvals() -> u32 {
    1
}

fn default_true_bool() -> bool {
    true
}

/// One approval stage within an ECO workflow definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EcoWorkflowStage {
    pub stage_id: String,
    pub name: String,
    #[serde(default = "default_stage_order")]
    pub order: u32,
    #[serde(default = "default_stage_mode")]
    pub mode: String,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default = "default_min_approvals")]
    pub min_approvals: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sla_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_user_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoWorkflowStagesEnvelope {
    #[serde(default = "default_workflow_version")]
    version: u32,
    stages: Vec<EcoWorkflowStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sla_hours: Option<u32>,
}

/// Template entry for a required or optional ECO release checklist item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EcoWorkflowChecklistTemplate {
    pub label: String,
    #[serde(default = "default_true_bool")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_rule_id: Option<String>,
}

/// Immutable workflow snapshot captured when an ECO is created or assigned a workflow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EcoWorkflowSnapshot {
    pub eco_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub lane: String,
    #[serde(default = "default_workflow_version")]
    pub version: u32,
    pub stages: Vec<EcoWorkflowStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sla_hours: Option<u32>,
    #[serde(default)]
    pub required_checklist: Vec<EcoWorkflowChecklistTemplate>,
    #[serde(default)]
    pub required_artifacts: Vec<String>,
    #[serde(default = "default_true_bool")]
    pub block_self_approval: bool,
    pub captured_at: String,
}

pub fn parse_workflow_stages_sla_and_version(
    row: &EcoWorkflowRow,
) -> (Vec<EcoWorkflowStage>, Option<u32>, u32) {
    let trimmed = row.stages_json.trim();
    if trimmed.starts_with('{')
        && let Ok(env) = serde_json::from_str::<EcoWorkflowStagesEnvelope>(trimmed)
    {
        let fallback_sum: u32 = env.stages.iter().filter_map(|s| s.sla_hours).sum();
        let sla = env.sla_hours.or((fallback_sum > 0).then_some(fallback_sum));
        return (env.stages, sla, env.version.max(1));
    }
    let stages = serde_json::from_str::<Vec<EcoWorkflowStage>>(trimmed).unwrap_or_default();
    let sum: u32 = stages.iter().filter_map(|s| s.sla_hours).sum();
    (stages, (sum > 0).then_some(sum), 1)
}

pub fn parse_workflow_stages_and_sla(row: &EcoWorkflowRow) -> (Vec<EcoWorkflowStage>, Option<u32>) {
    let (stages, sla, _) = parse_workflow_stages_sla_and_version(row);
    (stages, sla)
}

pub fn parse_workflow_stages(row: &EcoWorkflowRow) -> Vec<EcoWorkflowStage> {
    parse_workflow_stages_and_sla(row).0
}

pub fn encode_workflow_stages_json(
    stages: &[EcoWorkflowStage],
    workflow_sla_hours: Option<u32>,
    version: u32,
) -> ErpResult<String> {
    let env = EcoWorkflowStagesEnvelope {
        version: version.max(1),
        stages: stages.to_vec(),
        sla_hours: workflow_sla_hours,
    };
    serde_json::to_string(&env)
        .map_err(|e| ErpError::Validation(format!("serializing workflow stages: {e}")))
}

pub fn parse_workflow_checklist_templates(row: &EcoWorkflowRow) -> Vec<EcoWorkflowChecklistTemplate> {
    if let Ok(typed) =
        serde_json::from_str::<Vec<EcoWorkflowChecklistTemplate>>(&row.required_checklist_json)
    {
        return typed;
    }
    if let Ok(labels) = serde_json::from_str::<Vec<String>>(&row.required_checklist_json) {
        return labels
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|label| EcoWorkflowChecklistTemplate {
                label,
                required: true,
                linked_rule_id: None,
            })
            .collect();
    }
    Vec::new()
}

pub fn parse_workflow_artifacts(row: &EcoWorkflowRow) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(&row.required_artifacts_json).unwrap_or_default()
}

pub fn snapshot_from_workflow_row(eco_id: &str, row: &EcoWorkflowRow) -> EcoWorkflowSnapshot {
    let (stages, sla_hours, version) = parse_workflow_stages_sla_and_version(row);
    EcoWorkflowSnapshot {
        eco_id: eco_id.to_string(),
        workflow_id: row.workflow_id.clone(),
        workflow_name: row.name.clone(),
        lane: row.lane.clone(),
        version,
        stages,
        sla_hours,
        required_checklist: parse_workflow_checklist_templates(row),
        required_artifacts: parse_workflow_artifacts(row),
        block_self_approval: row.block_self_approval,
        captured_at: Utc::now().to_rfc3339(),
    }
}

pub fn workflow_row_from_snapshot(
    company: &CompanyCode,
    snap: &EcoWorkflowSnapshot,
) -> EcoWorkflowRow {
    let stages_json = encode_workflow_stages_json(&snap.stages, snap.sla_hours, snap.version)
        .unwrap_or_else(|_| "[]".into());
    EcoWorkflowRow {
        workflow_id: snap.workflow_id.clone(),
        company: company.clone(),
        name: snap.workflow_name.clone(),
        lane: snap.lane.clone(),
        stages_json,
        required_checklist_json: serde_json::to_string(&snap.required_checklist)
            .unwrap_or_else(|_| "[]".into()),
        required_artifacts_json: serde_json::to_string(&snap.required_artifacts)
            .unwrap_or_else(|_| "[]".into()),
        block_self_approval: snap.block_self_approval,
        is_default: false,
        created_at: snap.captured_at.clone(),
        updated_at: snap.captured_at.clone(),
    }
}

pub fn capture_eco_workflow_snapshot(
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    eco_id: &str,
    row: &EcoWorkflowRow,
) -> ErpResult<EcoWorkflowSnapshot> {
    let snap = snapshot_from_workflow_row(eco_id, row);
    let payload = serde_json::to_value(&snap)
        .map_err(|e| ErpError::Validation(format!("serializing workflow snapshot: {e}")))?;
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        actor_id,
        ECO_WORKFLOW_WRITER_ID,
        "eco",
        eco_id,
        "eco.workflow_snapshot_captured",
        payload,
    );
    db.append(&[ev])?;
    Ok(snap)
}

pub fn load_eco_workflow_snapshot(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
) -> ErpResult<Option<EcoWorkflowRow>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        aggregate_id: Some(eco_id.to_string()),
        event_type: Some("eco.workflow_snapshot_captured".to_string()),
        ..Default::default()
    })?;
    let mut latest: Option<EcoWorkflowSnapshot> = None;
    for ev in events {
        if let Ok(snap) = serde_json::from_value::<EcoWorkflowSnapshot>(ev.payload) {
            latest = Some(snap);
        }
    }
    Ok(latest.map(|s| workflow_row_from_snapshot(company, &s)))
}

pub fn load_all_eco_workflow_snapshots(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, EcoWorkflowRow>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("eco".to_string()),
        event_type: Some("eco.workflow_snapshot_captured".to_string()),
        ..Default::default()
    })?;
    let mut out = BTreeMap::new();
    for ev in events {
        if let Ok(snap) = serde_json::from_value::<EcoWorkflowSnapshot>(ev.payload) {
            out.insert(
                snap.eco_id.clone(),
                workflow_row_from_snapshot(company, &snap),
            );
        }
    }
    Ok(out)
}

pub fn serialize_eco_workflow(row: &EcoWorkflowRow) -> Value {
    let (stages, explicit_sla, version) = parse_workflow_stages_sla_and_version(row);
    let sla_hours = explicit_sla.or_else(|| {
        let sum: u32 = stages.iter().filter_map(|s| s.sla_hours).sum();
        (sum > 0).then_some(sum)
    });
    json!({
        "workflow_id": row.workflow_id,
        "company": row.company.as_str(),
        "name": row.name,
        "lane": row.lane,
        "version": version,
        "stages": stages,
        "sla_hours": sla_hours,
        "required_checklist": parse_workflow_checklist_templates(row),
        "required_artifacts": parse_workflow_artifacts(row),
        "block_self_approval": row.block_self_approval,
        "is_default": row.is_default,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

pub fn serialize_eco_comment(row: &EcoCommentRow) -> Value {
    let mentions: Vec<String> = serde_json::from_str(&row.mentions_json).unwrap_or_default();
    json!({
        "id": row.id,
        "eco_id": row.eco_id,
        "company": row.company.as_str(),
        "author_id": row.author_id,
        "author_name": row.author_name,
        "body": row.body,
        "mentions": mentions,
        "created_at": row.created_at,
    })
}

pub fn extract_at_mentions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for token in text.split_whitespace() {
        let Some(rest) = token.strip_prefix('@') else {
            continue;
        };
        let handle: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            .collect();
        let trimmed = handle.trim_end_matches('.');
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Ensures standard CCB, fast-track, and CAPA-fix ECO workflow templates exist for `company`.
pub fn ensure_default_eco_workflows(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<Vec<EcoWorkflowRow>> {
    let existing = db.list_eco_workflows(company, None)?;
    if !existing.is_empty() {
        return Ok(existing);
    }

    let now = Utc::now().to_rfc3339();
    let resolve_id = |base: &str| -> ErpResult<String> {
        match db.get_eco_workflow(base)? {
            Some(found) if found.company != *company => Ok(format!("{base}-{}", company.as_str())),
            _ => Ok(base.to_string()),
        }
    };

    let standard_stages = vec![
        EcoWorkflowStage {
            stage_id: "stage-eng-review".to_string(),
            name: "Engineering Review".to_string(),
            order: 1,
            mode: "parallel".to_string(),
            roles: vec!["engineer".to_string(), "admin".to_string()],
            min_approvals: 1,
            sla_hours: Some(24),
            escalation_role: Some("admin".to_string()),
            escalation_user_id: None,
        },
        EcoWorkflowStage {
            stage_id: "stage-qa-review".to_string(),
            name: "Quality Review".to_string(),
            order: 1,
            mode: "parallel".to_string(),
            roles: vec![
                "quality".to_string(),
                "quality_inspector".to_string(),
                "admin".to_string(),
            ],
            min_approvals: 1,
            sla_hours: Some(24),
            escalation_role: Some("admin".to_string()),
            escalation_user_id: None,
        },
        EcoWorkflowStage {
            stage_id: "stage-mfg-release".to_string(),
            name: "Manufacturing Release".to_string(),
            order: 2,
            mode: "sequential".to_string(),
            roles: vec![
                "manufacturing".to_string(),
                "planner".to_string(),
                "shop_floor_operator".to_string(),
                "admin".to_string(),
            ],
            min_approvals: 1,
            sla_hours: Some(24),
            escalation_role: Some("admin".to_string()),
            escalation_user_id: None,
        },
    ];
    let standard_checklist = vec![
        EcoWorkflowChecklistTemplate {
            label: "3D CAD model and drawing revision updated".to_string(),
            required: true,
            linked_rule_id: None,
        },
        EcoWorkflowChecklistTemplate {
            label: "BOM redlines and effectivity date (DATUV) verified".to_string(),
            required: true,
            linked_rule_id: None,
        },
        EcoWorkflowChecklistTemplate {
            label: "Open work order and purchase order blast radius reviewed".to_string(),
            required: true,
            linked_rule_id: None,
        },
        EcoWorkflowChecklistTemplate {
            label: "Inspection plan / FAI impact assessed".to_string(),
            required: false,
            linked_rule_id: None,
        },
    ];

    let fast_track_stages = vec![EcoWorkflowStage {
        stage_id: "stage-eng-lead".to_string(),
        name: "Engineering Lead Approval".to_string(),
        order: 1,
        mode: "sequential".to_string(),
        roles: vec!["engineer".to_string(), "admin".to_string()],
        min_approvals: 1,
        sla_hours: Some(12),
        escalation_role: Some("admin".to_string()),
        escalation_user_id: None,
    }];
    let fast_track_checklist = vec![
        EcoWorkflowChecklistTemplate {
            label: "Customer special-order requirement confirmed".to_string(),
            required: true,
            linked_rule_id: None,
        },
        EcoWorkflowChecklistTemplate {
            label: "BOM and routing redlines verified".to_string(),
            required: true,
            linked_rule_id: None,
        },
    ];

    let capa_fix_stages = vec![
        EcoWorkflowStage {
            stage_id: "stage-qa-capa".to_string(),
            name: "Quality Verification".to_string(),
            order: 1,
            mode: "parallel".to_string(),
            roles: vec![
                "quality".to_string(),
                "quality_inspector".to_string(),
                "admin".to_string(),
            ],
            min_approvals: 1,
            sla_hours: Some(24),
            escalation_role: Some("admin".to_string()),
            escalation_user_id: None,
        },
        EcoWorkflowStage {
            stage_id: "stage-eng-capa".to_string(),
            name: "Engineering Root-Cause Fix".to_string(),
            order: 1,
            mode: "parallel".to_string(),
            roles: vec!["engineer".to_string(), "admin".to_string()],
            min_approvals: 1,
            sla_hours: Some(24),
            escalation_role: Some("admin".to_string()),
            escalation_user_id: None,
        },
    ];
    let capa_fix_checklist = vec![
        EcoWorkflowChecklistTemplate {
            label: "Root cause and containment linked to NCR / CAPA".to_string(),
            required: true,
            linked_rule_id: None,
        },
        EcoWorkflowChecklistTemplate {
            label: "BOM, routing, or NC corrective change verified".to_string(),
            required: true,
            linked_rule_id: None,
        },
        EcoWorkflowChecklistTemplate {
            label: "Verification inspection plan updated".to_string(),
            required: true,
            linked_rule_id: None,
        },
    ];

    let defaults = vec![
        EcoWorkflowRow {
            workflow_id: resolve_id("WF-STANDARD-CCB")?,
            company: company.clone(),
            name: "Standard Change Control Board (CCB)".to_string(),
            lane: "standard_ccb".to_string(),
            stages_json: serde_json::to_string(&standard_stages).unwrap_or_else(|_| "[]".into()),
            required_checklist_json: serde_json::to_string(&standard_checklist)
                .unwrap_or_else(|_| "[]".into()),
            required_artifacts_json: serde_json::to_string(&["cad_model", "drawing_pdf"])
                .unwrap_or_else(|_| "[]".into()),
            block_self_approval: true,
            is_default: true,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        EcoWorkflowRow {
            workflow_id: resolve_id("WF-FAST-TRACK")?,
            company: company.clone(),
            name: "Special-Order Fast-Track".to_string(),
            lane: "special_order_fast_track".to_string(),
            stages_json: serde_json::to_string(&fast_track_stages).unwrap_or_else(|_| "[]".into()),
            required_checklist_json: serde_json::to_string(&fast_track_checklist)
                .unwrap_or_else(|_| "[]".into()),
            required_artifacts_json: "[]".to_string(),
            block_self_approval: false,
            is_default: false,
            created_at: now.clone(),
            updated_at: now.clone(),
        },
        EcoWorkflowRow {
            workflow_id: resolve_id("WF-CAPA-FIX")?,
            company: company.clone(),
            name: "Quality CAPA Process / BOM Fix".to_string(),
            lane: "quality_capa_fix".to_string(),
            stages_json: serde_json::to_string(&capa_fix_stages).unwrap_or_else(|_| "[]".into()),
            required_checklist_json: serde_json::to_string(&capa_fix_checklist)
                .unwrap_or_else(|_| "[]".into()),
            required_artifacts_json: serde_json::to_string(&["capa_record"])
                .unwrap_or_else(|_| "[]".into()),
            block_self_approval: true,
            is_default: false,
            created_at: now.clone(),
            updated_at: now,
        },
    ];

    for wf in &defaults {
        db.upsert_eco_workflow(wf)?;
    }

    db.list_eco_workflows(company, None)
}
