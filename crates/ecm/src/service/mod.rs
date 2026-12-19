//! Tenant-scoped Engineering Change Management (ECM) services:
//! workflow templates, immutable snapshots, SLA tracking, CCB sign-offs,
//! checklists, threaded comments, special-order impact, work-order cutover,
//! ECO implementation, and 3D CAD comparison blast-radius analysis.

pub mod compare;
pub mod ecos;
pub mod governance;
pub mod implement;
pub mod lifecycle;
pub mod workflows;

use std::collections::{BTreeMap, BTreeSet};

use bomcad_cad_bridge::service::{
    CadHostRoots, CadServiceError, is_uuid_like_str, resolve_actor_display_name,
    resolve_optional_actor_display_name,
};
use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, EventFilter, EventStore, PartId,
    Permission, PlantId, Qty, Revision, Role, Unit,
};
use bomcad_ledger::inventory_service::{
    LedgerCaller, LedgerServiceError, default_plant_for_company, list_all_master,
};
use bomcad_master::{
    BomLineRecord, BomRecord, EcoBomChangeRecord, EcoRecord, EcoRoutingChangeRecord,
    PurchaseOrderRecord, PurchaseOrderStatus as MasterPoStatus, RoutingOpRecord,
};
use bomcad_platform_db::{
    EcoChecklistItemRow, EcoCommentRow, EcoRow, EcoSignoffRow, TenantDb,
};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::service::QualityError;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use thiserror::Error;

use crate::impact::bom_revision_rank;
use crate::{ManufacturingProcessKind, RevisionBomLine};

pub const ECM_WRITER_ID: &str = "ecm";

pub const PERMS_APPROVE_ECO: &[Permission] = &[Permission::ApproveEco];

pub const PERMS_CCB_REVIEWER: &[Permission] = &[
    Permission::ApproveEco,
    Permission::ManageQuality,
    Permission::EditPlanningParams,
    Permission::ManageProcurementMaster,
    Permission::Admin,
];

pub const PERMS_ECO_SO_LINK: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::ManageQuality,
    Permission::WriteSales,
    Permission::Admin,
];

pub const PERMS_PUSH_WORK_ORDERS: &[Permission] = &[
    Permission::ApproveEco,
    Permission::ReleaseProduction,
];

pub const ROLES_CCB_HUMAN: &[Role] = &[
    Role::Admin,
    Role::Engineer,
    Role::Buyer,
    Role::Planner,
    Role::WarehouseOperator,
    Role::ShopFloorOperator,
    Role::SalesRep,
    Role::Accountant,
    Role::QualityInspector,
];

/// Verified tenant caller context for ECM and ECO governance operations.
pub struct EcmCaller<'a> {
    pub tenant: &'a str,
    pub user_id: &'a str,
    pub display_name: &'a str,
    pub actor: &'a Actor,
    pub is_agent: bool,
    pub is_local_owner: bool,
    pub active_member_count: usize,
    pub host_roots: &'a CadHostRoots,
    pub resolve_user: &'a dyn Fn(&str) -> Option<(String, String)>,
    pub member_names: &'a BTreeMap<String, String>,
}

impl<'a> EcmCaller<'a> {
    pub fn as_ledger_caller(&self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }

    pub fn resolve_actor_display_name(&self, user_id: &str, fallback_name: Option<&str>) -> String {
        resolve_actor_display_name(self.resolve_user, user_id, fallback_name)
    }

    pub fn resolve_optional_actor_display_name(&self, actor_id: &str) -> Option<String> {
        resolve_optional_actor_display_name(
            self.resolve_user,
            Some(self.member_names),
            actor_id,
        )
    }
}

/// Successful ECM service outcome paired with zero or more tenant SSE event payloads.
#[derive(Debug, Clone)]
pub struct EcmOutcome {
    pub data: Value,
    pub notify_events: Vec<Value>,
}

impl EcmOutcome {
    pub fn ok(data: Value) -> Self {
        Self {
            data,
            notify_events: Vec::new(),
        }
    }

    pub fn with_event(data: Value, event: Value) -> Self {
        Self {
            data,
            notify_events: vec![event],
        }
    }

    pub fn with_events(data: Value, notify_events: Vec<Value>) -> Self {
        Self {
            data,
            notify_events,
        }
    }
}

/// Domain errors returned by ECM workflows, CCB governance, and ECO implementation.
#[derive(Debug, Error)]
pub enum EcmServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{message}")]
    Conflict {
        message: String,
        details: Option<Value>,
    },
    #[error("{message}")]
    Unprocessable {
        code: &'static str,
        message: String,
        details: Option<Value>,
    },
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl EcmServiceError {
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict {
            message: message.into(),
            details: None,
        }
    }

    pub fn conflict_with_details(message: impl Into<String>, details: Value) -> Self {
        Self::Conflict {
            message: message.into(),
            details: Some(details),
        }
    }
}

impl From<LedgerServiceError> for EcmServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::conflict(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<CadServiceError> for EcmServiceError {
    fn from(err: CadServiceError) -> Self {
        match err {
            CadServiceError::BadRequest {
                code,
                message,
                details,
            }
            | CadServiceError::Unprocessable {
                code,
                message,
                details,
            } => Self::Unprocessable {
                code,
                message,
                details,
            },
            CadServiceError::Validation(m) => Self::Validation(m),
            CadServiceError::NotFound(m) => Self::NotFound(m),
            CadServiceError::Forbidden(m) => Self::Forbidden(m),
            CadServiceError::Conflict(m) => Self::conflict(m),
            CadServiceError::Internal(m) => Self::Internal(m),
            CadServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<QualityError> for EcmServiceError {
    fn from(err: QualityError) -> Self {
        match err {
            QualityError::Validation(m) | QualityError::BadRequest(m) => Self::Validation(m),
            QualityError::NotFound(m) => Self::NotFound(m),
            QualityError::Forbidden(m) => Self::Forbidden(m),
            QualityError::Conflict(m) => Self::conflict(m),
            QualityError::Custom {
                code,
                message,
                details,
                ..
            } => Self::Unprocessable {
                code,
                message,
                details: (!details.is_null()).then_some(details),
            },
            QualityError::Internal(m) => Self::Internal(m),
        }
    }
}

pub type EcmServiceResult<T> = Result<T, EcmServiceError>;

pub(crate) fn enforce_ccb_reviewer_write(
    caller: &EcmCaller<'_>,
    company: &CompanyCode,
) -> EcmServiceResult<()> {
    if caller.is_agent {
        return Err(EcmServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    Authorizer::check_any(caller.actor, PERMS_CCB_REVIEWER, company, None).map_err(|_| {
        EcmServiceError::Forbidden(
            "ECO CCB review actions require Engineering, Quality, Planning, Procurement, or Administrator permission"
                .into(),
        )
    })
}

pub(crate) fn enforce_eco_so_link_write(
    caller: &EcmCaller<'_>,
    company: &CompanyCode,
) -> EcmServiceResult<()> {
    if caller.is_agent {
        return Err(EcmServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    Authorizer::check_any(caller.actor, PERMS_ECO_SO_LINK, company, None).map_err(|_| {
        EcmServiceError::Forbidden(
            "Linking a sales order to an ECO requires Engineering, Quality, Sales, or Administrator permission"
                .into(),
        )
    })
}

pub(crate) fn enforce_ccb_human_actor(
    caller: &EcmCaller<'_>,
    company: &CompanyCode,
    action_label: &str,
) -> EcmServiceResult<()> {
    if caller.is_agent {
        return Err(EcmServiceError::Forbidden(format!(
            "Agent tokens cannot {action_label}"
        )));
    }
    let has_human_role = caller
        .actor
        .roles
        .iter()
        .any(|r| !matches!(r, Role::Auditor | Role::Agent));
    if !has_human_role {
        return Err(EcmServiceError::Forbidden(format!(
            "Read-only auditors and agents cannot {action_label}"
        )));
    }
    if !caller.actor.can_access_scope(company, None) {
        return Err(EcmServiceError::Forbidden(format!(
            "Insufficient company scope for '{}'",
            company.as_str()
        )));
    }
    Ok(())
}

pub(crate) fn resolve_default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> EcmServiceResult<PlantId> {
    if let Some(p) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PlantId::new(p));
    }
    Ok(default_plant_for_company(db, company)?)
}

pub(crate) fn parse_opt_decimal(raw: Option<&str>, field: &str) -> EcmServiceResult<Option<Decimal>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| EcmServiceError::Validation(format!("invalid decimal '{s}' for '{field}'"))),
    }
}

pub(crate) fn parse_opt_naive_date(
    raw: Option<&str>,
    field: &str,
) -> EcmServiceResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => {
            if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
                return Ok(Some(d));
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                return Ok(Some(dt.date_naive()));
            }
            if s.len() >= 10
                && let Ok(d) = NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d")
            {
                return Ok(Some(d));
            }
            Err(EcmServiceError::Validation(format!(
                "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
            )))
        }
    }
}

pub(crate) fn parse_rfc3339_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub(crate) fn parse_process_kind(raw: Option<&str>) -> EcmServiceResult<ManufacturingProcessKind> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(ManufacturingProcessKind::SubtractiveCnc),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "subtractive_cnc" | "subtractive" | "cnc" | "machining" => {
                Ok(ManufacturingProcessKind::SubtractiveCnc)
            }
            "additive_print" | "additive_fff" | "additive" | "fff" | "3d_print" | "print" => {
                Ok(ManufacturingProcessKind::AdditivePrint)
            }
            "assembly" | "assy" => Ok(ManufacturingProcessKind::Assembly),
            other => Err(EcmServiceError::Validation(format!(
                "invalid process_kind '{other}'; expected subtractive_cnc, additive_fff, additive_print, or assembly"
            ))),
        },
    }
}

pub(crate) fn serialize_eco_signoff(caller: &EcmCaller<'_>, row: &EcoSignoffRow) -> Value {
    let stored = row.actor_name.trim();
    let actor_name = if !stored.is_empty()
        && !stored.eq_ignore_ascii_case("local-owner")
        && !is_uuid_like_str(stored)
    {
        Some(stored.to_string())
    } else {
        caller.resolve_optional_actor_display_name(&row.actor_id)
    };
    let mut obj = json!({
        "id": row.id,
        "eco_id": row.eco_id,
        "company": row.company.as_str(),
        "stage_id": row.stage_id,
        "stage_name": row.stage_name,
        "role": row.role,
        "actor_id": row.actor_id,
        "actor_name": actor_name,
        "decision": row.decision,
        "created_at": row.created_at,
    });
    if let Some(ref c) = row.comment {
        obj["comment"] = json!(c);
    }
    obj
}

pub(crate) fn serialize_eco_checklist_item(
    caller: &EcmCaller<'_>,
    item: &EcoChecklistItemRow,
) -> Value {
    let completed_by_name = item
        .completed_by
        .as_deref()
        .and_then(|id| caller.resolve_optional_actor_display_name(id));
    let mut obj = json!({
        "id": item.id,
        "eco_id": item.eco_id,
        "company": item.company.as_str(),
        "label": item.label,
        "required": item.required,
        "completed": item.completed,
        "completed_by": item.completed_by,
        "completed_by_name": completed_by_name,
        "completed_at": item.completed_at,
    });
    if let Some(ref rule_id) = item.linked_rule_id {
        obj["linked_rule_id"] = json!(rule_id);
    }
    obj
}

pub(crate) fn serialize_eco_comment(row: &EcoCommentRow) -> Value {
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

pub(crate) fn extract_at_mentions(text: &str) -> Vec<String> {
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

pub(crate) fn parse_tolerant_bom_changes(val: &Value) -> Vec<EcoBomChangeRecord> {
    if let Ok(direct) = serde_json::from_value::<Vec<EcoBomChangeRecord>>(val.clone()) {
        return direct;
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_action = obj
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let part_str = obj
            .get("part_id")
            .or_else(|| obj.get("component_part_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_action.is_empty() || part_str.is_empty() {
            continue;
        }
        let action = match raw_action.to_ascii_lowercase().as_str() {
            "replace" => "replace_part".to_string(),
            "update_qty" => "change_qty".to_string(),
            other => other.to_string(),
        };
        let replacement_part_id = obj
            .get("replacement_part_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PartId::new);
        let qty_per = obj
            .get("qty_per")
            .or_else(|| obj.get("new_qty"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.trim().parse::<Decimal>().ok())
                    .or_else(|| v.as_i64().map(Decimal::from))
                    .or_else(|| v.as_f64().and_then(|f| Decimal::try_from(f).ok()))
            });
        let unit = obj
            .get("unit")
            .and_then(Value::as_str)
            .and_then(|s| Unit::parse(s).ok());
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        out.push(EcoBomChangeRecord {
            action,
            part_id: PartId::new(part_str),
            replacement_part_id,
            qty_per,
            unit,
            note,
        });
    }
    out
}

pub fn eco_row_to_record(row: EcoRow) -> EcoRecord {
    if let Ok(mut rec) = serde_json::from_str::<EcoRecord>(&row.payload_json) {
        rec.eco_id = row.eco_id;
        if !row.status.trim().is_empty() {
            rec.status = row.status;
        }
        if rec.created_at.as_deref().is_none_or(|s| s.trim().is_empty())
            && !row.created_at.trim().is_empty()
        {
            rec.created_at = Some(row.created_at);
        }
        return rec;
    }
    let payload: Value = serde_json::from_str(&row.payload_json).unwrap_or(Value::Null);
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let affected_op_seq = payload
        .get("affected_op_seq")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let held_work_orders = payload
        .get("held_work_orders")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let stale_nc_programs = payload
        .get("stale_nc_programs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let bom_changes = payload
        .get("bom_changes")
        .map(parse_tolerant_bom_changes)
        .unwrap_or_default();
    EcoRecord {
        eco_id: row.eco_id,
        company: row.company,
        part_id: PartId::new(row.part_id),
        from_rev: Revision::new(row.from_rev),
        to_rev: Revision::new(row.to_rev),
        title: row.title,
        reason,
        status: row.status,
        process_kind: row.process_kind,
        before_file_id: row.before_file_id,
        after_file_id: row.after_file_id,
        affected_op_seq,
        held_work_orders,
        stale_nc_programs,
        bom_changes,
        effective_date: None,
        routing_changes: Vec::new(),
        sales_order_id: None,
        customer_id: None,
        wbs_id: None,
        source_ncr_id: None,
        source_capa_id: None,
        workflow_id: None,
        lane: None,
        priority: None,
        assignee: None,
        due_date: None,
        external_issue_key: None,
        drafted_by: None,
        rejected_reason: None,
        changes_requested_note: None,
        created_at: (!row.created_at.trim().is_empty()).then_some(row.created_at),
    }
}

pub fn load_company_ecos(db: &TenantDb, company: &CompanyCode) -> EcmServiceResult<Vec<EcoRecord>> {
    let rows = db.list_ecos(company, None, None)?;
    Ok(rows.into_iter().map(eco_row_to_record).collect())
}

pub fn find_company_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
) -> EcmServiceResult<EcoRecord> {
    load_company_ecos(db, company)?
        .into_iter()
        .find(|e| e.eco_id == eco_id)
        .ok_or_else(|| EcmServiceError::NotFound(format!("ECO '{eco_id}' not found")))
}

pub(crate) fn select_active_bom_for_eco<'a>(
    boms: &'a [BomRecord],
    eco: &EcoRecord,
) -> Option<&'a BomRecord> {
    let candidates: Vec<&BomRecord> = boms
        .iter()
        .filter(|b| b.parent_item_id == eco.part_id)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    if let Some(exact) = candidates
        .iter()
        .copied()
        .filter(|b| b.revision.as_str().eq_ignore_ascii_case(eco.from_rev.as_str()))
        .max_by(|a, b| bom_revision_rank(a).cmp(&bom_revision_rank(b)))
    {
        return Some(exact);
    }
    let non_target: Vec<&BomRecord> = candidates
        .iter()
        .copied()
        .filter(|b| !b.revision.as_str().eq_ignore_ascii_case(eco.to_rev.as_str()))
        .collect();
    let pool = if !non_target.is_empty() {
        non_target
    } else {
        candidates
    };
    pool.into_iter()
        .max_by(|a, b| bom_revision_rank(a).cmp(&bom_revision_rank(b)))
}

pub(crate) fn validate_eco_bom_changes(changes: &[EcoBomChangeRecord]) -> EcmServiceResult<()> {
    for (idx, ch) in changes.iter().enumerate() {
        let part = ch.part_id.as_str().trim();
        if part.is_empty() {
            return Err(EcmServiceError::Validation(format!(
                "BOM change {} must specify a part_id",
                idx + 1
            )));
        }
        let action = ch.action.trim().to_ascii_lowercase();
        match action.as_str() {
            "add" => {
                if let Some(q) = ch.qty_per
                    && q <= Decimal::ZERO
                {
                    return Err(EcmServiceError::Validation(format!(
                        "BOM change {} ('add' for '{part}') qty_per must be positive",
                        idx + 1
                    )));
                }
            }
            "remove" => {}
            "change_qty" | "update_qty" => {
                if !ch.qty_per.is_some_and(|q| q > Decimal::ZERO) {
                    return Err(EcmServiceError::Validation(format!(
                        "BOM change {} ('change_qty' for '{part}') requires a positive qty_per",
                        idx + 1
                    )));
                }
            }
            "replace_part" | "replace" => {
                if !ch
                    .replacement_part_id
                    .as_ref()
                    .is_some_and(|r| !r.as_str().trim().is_empty())
                {
                    return Err(EcmServiceError::Validation(format!(
                        "BOM change {} ('replace_part' for '{part}') requires replacement_part_id",
                        idx + 1
                    )));
                }
                if let Some(q) = ch.qty_per
                    && q <= Decimal::ZERO
                {
                    return Err(EcmServiceError::Validation(format!(
                        "BOM change {} ('replace_part' for '{part}') qty_per must be positive",
                        idx + 1
                    )));
                }
            }
            other => {
                return Err(EcmServiceError::Validation(format!(
                    "unsupported BOM change action '{other}'; expected add, remove, change_qty, or replace_part"
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_eco_routing_changes(
    changes: &[EcoRoutingChangeRecord],
) -> EcmServiceResult<()> {
    for (idx, ch) in changes.iter().enumerate() {
        if ch.seq == 0 {
            return Err(EcmServiceError::Validation(format!(
                "Routing change {} must specify a positive operation sequence (seq >= 1)",
                idx + 1
            )));
        }
        if let Some(setup) = ch.setup_min
            && setup < Decimal::ZERO
        {
            return Err(EcmServiceError::Validation(format!(
                "Routing change {} setup_min cannot be negative",
                idx + 1
            )));
        }
        if let Some(run) = ch.run_min_per_unit
            && run < Decimal::ZERO
        {
            return Err(EcmServiceError::Validation(format!(
                "Routing change {} run_min_per_unit cannot be negative",
                idx + 1
            )));
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" | "update" | "modify" | "remove" | "delete" => {}
            other => {
                return Err(EcmServiceError::Validation(format!(
                    "unsupported routing change action '{other}'; expected add, update, or remove"
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn apply_eco_bom_changes_to_lines(
    lines: &mut Vec<BomLineRecord>,
    changes: &[EcoBomChangeRecord],
    effective_date: NaiveDate,
    preserve_effectivity_history: bool,
) {
    let prev_day = effective_date.pred_opt().unwrap_or(effective_date);
    for ch in changes {
        let target_part = ch.part_id.as_str().trim();
        if target_part.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                let qty = ch.qty_per.unwrap_or(Decimal::ONE);
                if let Some(existing) = lines.iter_mut().find(|l| {
                    l.component_item_id.as_str() == target_part
                        && l.effective_to.is_none_or(|d| d >= effective_date)
                }) {
                    existing.qty_per = qty;
                    if let Some(u) = ch.unit {
                        existing.unit = u;
                    }
                    existing.effective_from = Some(effective_date);
                } else {
                    lines.push(BomLineRecord {
                        component_item_id: PartId::new(target_part),
                        qty_per: qty,
                        unit: ch.unit.unwrap_or(Unit::Ea),
                        fixed_qty: false,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: None,
                        is_optional: false,
                        effective_from: Some(effective_date),
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    });
                }
            }
            "remove" => {
                if preserve_effectivity_history {
                    for l in lines.iter_mut() {
                        if l.component_item_id.as_str() == target_part
                            && l.effective_to.is_none_or(|d| d >= effective_date)
                        {
                            l.effective_to = Some(prev_day);
                        }
                    }
                } else {
                    lines.retain(|l| l.component_item_id.as_str() != target_part);
                }
            }
            "change_qty" | "update_qty" => {
                if let Some(q) = ch.qty_per {
                    if preserve_effectivity_history {
                        let mut additions = Vec::new();
                        for l in lines.iter_mut() {
                            if l.component_item_id.as_str() == target_part
                                && l.effective_to.is_none_or(|d| d >= effective_date)
                            {
                                l.effective_to = Some(prev_day);
                                let mut new_line = l.clone();
                                new_line.qty_per = q;
                                if let Some(u) = ch.unit {
                                    new_line.unit = u;
                                }
                                new_line.effective_from = Some(effective_date);
                                new_line.effective_to = None;
                                additions.push(new_line);
                            }
                        }
                        lines.extend(additions);
                    } else {
                        for l in lines.iter_mut() {
                            if l.component_item_id.as_str() == target_part
                                && l.effective_to.is_none_or(|d| d >= effective_date)
                            {
                                l.qty_per = q;
                                if let Some(u) = ch.unit {
                                    l.unit = u;
                                }
                            }
                        }
                    }
                }
            }
            "replace_part" | "replace" => {
                if let Some(repl) = ch
                    .replacement_part_id
                    .as_ref()
                    .map(|p| p.as_str().trim())
                    .filter(|s| !s.is_empty())
                {
                    if preserve_effectivity_history {
                        let mut additions = Vec::new();
                        for l in lines.iter_mut() {
                            if l.component_item_id.as_str() == target_part
                                && l.effective_to.is_none_or(|d| d >= effective_date)
                            {
                                l.effective_to = Some(prev_day);
                                let mut new_line = l.clone();
                                new_line.component_item_id = PartId::new(repl);
                                if let Some(q) = ch.qty_per {
                                    new_line.qty_per = q;
                                }
                                if let Some(u) = ch.unit {
                                    new_line.unit = u;
                                }
                                new_line.effective_from = Some(effective_date);
                                new_line.effective_to = None;
                                additions.push(new_line);
                            }
                        }
                        lines.extend(additions);
                    } else {
                        for l in lines.iter_mut() {
                            if l.component_item_id.as_str() == target_part {
                                l.component_item_id = PartId::new(repl);
                                if let Some(q) = ch.qty_per {
                                    l.qty_per = q;
                                }
                                if let Some(u) = ch.unit {
                                    l.unit = u;
                                }
                                l.effective_from = Some(effective_date);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn apply_eco_routing_changes_to_ops(
    ops: &mut Vec<RoutingOpRecord>,
    changes: &[EcoRoutingChangeRecord],
) {
    for ch in changes {
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                if let Some(existing) = ops.iter_mut().find(|o| o.op_seq == ch.seq) {
                    if let Some(ref name) = ch.op_name {
                        existing.name = name.trim().to_string();
                    }
                    if let Some(ref wc) = ch.work_center {
                        existing.work_center_id = wc.trim().to_string();
                    }
                    if let Some(setup) = ch.setup_min {
                        existing.setup_minutes = setup;
                    }
                    if let Some(run) = ch.run_min_per_unit {
                        existing.run_minutes_per_unit = run;
                    }
                } else {
                    ops.push(RoutingOpRecord {
                        op_seq: ch.seq,
                        name: ch
                            .op_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| format!("Operation {}", ch.seq)),
                        work_center_id: ch
                            .work_center
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| "WC-DEFAULT".to_string()),
                        setup_minutes: ch.setup_min.unwrap_or(Decimal::ZERO),
                        run_minutes_per_unit: ch.run_min_per_unit.unwrap_or(Decimal::ZERO),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        min_send_ahead: None,
                        auto_release_on_confirm: false,
                        inspection_plan_id: None,
                    });
                }
            }
            "update" | "modify" => {
                if let Some(existing) = ops.iter_mut().find(|o| o.op_seq == ch.seq) {
                    if let Some(ref name) = ch.op_name
                        && !name.trim().is_empty()
                    {
                        existing.name = name.trim().to_string();
                    }
                    if let Some(ref wc) = ch.work_center
                        && !wc.trim().is_empty()
                    {
                        existing.work_center_id = wc.trim().to_string();
                    }
                    if let Some(setup) = ch.setup_min {
                        existing.setup_minutes = setup;
                    }
                    if let Some(run) = ch.run_min_per_unit {
                        existing.run_minutes_per_unit = run;
                    }
                }
            }
            "remove" | "delete" => {
                ops.retain(|o| o.op_seq != ch.seq);
            }
            _ => {}
        }
    }
    ops.sort_by_key(|o| o.op_seq);
}

pub(crate) fn build_revision_bom_lines(
    lines: &[BomLineRecord],
    as_of: NaiveDate,
    cost_by_part: &BTreeMap<String, Decimal>,
) -> Vec<RevisionBomLine> {
    lines
        .iter()
        .filter(|l| {
            l.effective_from.is_none_or(|d| d <= as_of)
                && l.effective_to.is_none_or(|d| d >= as_of)
        })
        .enumerate()
        .map(|(idx, l)| {
            let unit_cost = cost_by_part
                .get(l.component_item_id.as_str())
                .copied()
                .unwrap_or(Decimal::ZERO);
            RevisionBomLine::new(
                (idx as u32) + 1,
                l.component_item_id.clone(),
                Qty::new(l.qty_per, l.unit),
                unit_cost,
            )
        })
        .collect()
}

fn map_master_po_status(status: MasterPoStatus) -> PoStatus {
    match status {
        MasterPoStatus::Draft => PoStatus::Draft,
        MasterPoStatus::Issued => PoStatus::Approved,
        MasterPoStatus::PartiallyReceived => PoStatus::PartiallyReceived,
        MasterPoStatus::Received => PoStatus::Received,
        MasterPoStatus::Closed => PoStatus::Closed,
        MasterPoStatus::Cancelled => PoStatus::Cancelled,
    }
}

pub(crate) fn hydrate_open_purchase_orders(
    db: &TenantDb,
    company: &CompanyCode,
    functional_currency: Currency,
    extra: Vec<PurchaseOrder>,
) -> EcmServiceResult<Vec<PurchaseOrder>> {
    let mut purchase_orders = extra;
    let mut seen_po_ids: BTreeSet<String> = purchase_orders.iter().map(|p| p.id.clone()).collect();

    let po_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    })?;
    for ev in &po_events {
        if seen_po_ids.insert(ev.aggregate_id.clone())
            && let Ok(po) =
                PurchaseOrder::replay_from_store_for_company(db, company, &ev.aggregate_id)
        {
            purchase_orders.push(po);
        }
    }

    let master_pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    for mpo in master_pos {
        if matches!(
            mpo.status,
            MasterPoStatus::Received | MasterPoStatus::Closed | MasterPoStatus::Cancelled
        ) {
            continue;
        }
        if !seen_po_ids.insert(mpo.id.clone()) {
            continue;
        }
        let lines: Vec<PoLine> = mpo
            .lines
            .into_iter()
            .map(|l| PoLine {
                line_no: l.line_no,
                part_id: l.item_id,
                description: l.description,
                ordered_qty: l.qty_ordered,
                received_qty: l.qty_received,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_cost,
                weight_kg_per_unit: None,
                wbs_id: l.wbs_id,
                expected_delivery: l
                    .vendor_confirmed_date
                    .or(l.vendor_promise_date)
                    .or(l.required_date)
                    .or(mpo.expected_date),
            })
            .collect();
        purchase_orders.push(PurchaseOrder {
            id: mpo.id,
            company: mpo.company,
            plant: mpo.plant_id,
            vendor_id: mpo.vendor_id,
            currency: mpo.currency,
            functional_currency,
            fx_rate_to_functional: Decimal::ONE,
            status: map_master_po_status(mpo.status),
            rfq_id: None,
            created_by: "master".to_string(),
            approved_by: None,
            created_at: Utc::now(),
            approved_at: None,
            lines,
            receipts: Vec::new(),
            cancel_reason: None,
        });
    }

    Ok(purchase_orders)
}
