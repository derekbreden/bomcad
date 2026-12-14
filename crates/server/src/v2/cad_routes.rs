//! Wave 2 CAD Bridge, CNC Analysis, NC Toolpath Analysis, and 3D Compare + Subtractive ECO
//! Blast-Radius routes under `/api/v2/tenants/{tenant}/cad/*`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post, put};
use bomcad_auth::AuthMode;
use bomcad_cad_bridge::sync_cad_project_to_tenant_db;
use bomcad_compare::compare_scenes_with_fallback;
use bomcad_ecm::blast_radius::{NcProgramRef, identify_subtractive_stop_work_and_stale_nc};
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    ManufacturingProcessKind, RevisionBomLine, SceneRef, WorkOrderOpSplit, compute_blast_radius,
};
use bomcad_erp_core::{
    Authorizer, CompanyCode, Currency, CustomerId, EventEnvelope, EventFilter, EventStore, PartId,
    Permission, PlantId, Qty, Revision, Role, StorageLocation, Unit, WbsId,
};
use bomcad_eto::{
    BomLineMaturity, CreateEtoProjectInput, EtoProject, ProgressiveBom, ProgressiveBomLine,
    WbsElement, WbsPhase, WbsStatus, empty_progressive_bom, freeze_progressive_bom,
};
use bomcad_fit::{Kind as FitKind, Meant as FitMeant, Options as FitOptions, State as FitState};
use bomcad_io::LoadOptions;
use bomcad_ledger::{RemnantLedger, RemnantStatus, StockBucket, StockLedger};
use bomcad_master::{
    BomLineRecord, BomRecord, CompanyRecord, CustomerRecord, EcoBomChangeRecord, EcoRecord,
    EcoRoutingChangeRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore,
    PlantMrpSettings, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus as MasterPoStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, RoutingOpRecord, RoutingRecord,
    SalesOrderRecord, SalesOrderStatus, WorkCenterRecord, WorkOrderComponentRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_ops::{OpsEngine, WorkOrder, WorkOrderId};
use bomcad_platform_db::{
    CadFitRuleRow, CadFitRunRow, DrawingBalloonRow, EcoChecklistItemRow, EcoCommentRow, EcoRow,
    EcoSignoffRow, EcoWorkflowRow, FilePdmFieldsUpdate, TenantDb, TenantFileRow,
};
use bomcad_print::{NcAnalysisOptions, PrintFile, parse_nc_str};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_query::{
    DisplayUnits, Prepared, StockAllowances, analyze_scene, geometry as cad_geometry,
};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::params;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

const MAX_TENANT_FILE_BYTES: usize = 50 * 1024 * 1024;
const CAD_WRITER_ID: &str = "v2-cad";

const CCB_REVIEWER_PERMISSIONS: &[Permission] = &[
    Permission::ApproveEco,
    Permission::ManageQuality,
    Permission::EditPlanningParams,
    Permission::ManageProcurementMaster,
    Permission::Admin,
];

const PDM_WRITE_PERMISSIONS: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::ManageQuality,
    Permission::Admin,
];

const ECO_SO_LINK_PERMISSIONS: &[Permission] = &[
    Permission::EditEngineeringMaster,
    Permission::ManageQuality,
    Permission::WriteSales,
    Permission::Admin,
];

const DEFAULT_SHOP_LABOR_RATE_PER_HR: i64 = 85;
const SHIFT_MINUTES_PER_DAY: i64 = 480;

fn enforce_write_role_before_parse(
    principal: &bomcad_auth::AuthenticatedPrincipal,
    perm: Permission,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    if !principal.actor.has_permission(perm) {
        return Err(ApiV2Err::forbidden(format!(
            "insufficient permission: {perm}"
        )));
    }
    Ok(())
}

fn enforce_ccb_reviewer_write(
    principal: &bomcad_auth::AuthenticatedPrincipal,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    Authorizer::check_any(&principal.actor, CCB_REVIEWER_PERMISSIONS, company, None).map_err(|_| {
        ApiV2Err::forbidden(
            "ECO CCB review actions require Engineering, Quality, Planning, Procurement, or Administrator permission",
        )
    })
}

fn enforce_ccb_signoff_actor_before_parse(
    principal: &bomcad_auth::AuthenticatedPrincipal,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "Agent tokens cannot sign off engineering change orders",
        ));
    }
    let has_human_ccb_role = principal
        .actor
        .roles
        .iter()
        .any(|r| !matches!(r, Role::Auditor | Role::Agent));
    if !has_human_ccb_role {
        return Err(ApiV2Err::forbidden(
            "Read-only auditors and agents cannot sign off engineering change orders",
        ));
    }
    Ok(())
}

fn enforce_ccb_comment_actor_before_parse(
    principal: &bomcad_auth::AuthenticatedPrincipal,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "Agent tokens cannot post comments on engineering change orders",
        ));
    }
    let allowed = principal.actor.has_permission(Permission::WriteDraft)
        || principal
            .actor
            .roles
            .iter()
            .any(|r| !matches!(r, Role::Auditor | Role::Agent));
    if !allowed {
        return Err(ApiV2Err::forbidden(
            "Read-only auditors and agents cannot post comments on engineering change orders",
        ));
    }
    Ok(())
}

fn enforce_pdm_write(
    principal: &bomcad_auth::AuthenticatedPrincipal,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    Authorizer::check_any(&principal.actor, PDM_WRITE_PERMISSIONS, company, None).map_err(|_| {
        ApiV2Err::forbidden(
            "PDM vault operations require Engineering or Quality management permission",
        )
    })
}

fn enforce_eco_so_link_write(
    principal: &bomcad_auth::AuthenticatedPrincipal,
    company: &CompanyCode,
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    Authorizer::check_any(&principal.actor, ECO_SO_LINK_PERMISSIONS, company, None).map_err(|_| {
        ApiV2Err::forbidden(
            "Linking a sales order to an ECO requires Engineering, Quality, Sales, or Administrator permission",
        )
    })
}

/// Peeks an optional `company` field from raw JSON bytes without failing on malformed or
/// incomplete request bodies so RBAC checks always run before body validation (`403` vs `422`).
fn peek_company_from_body(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    serde_json::from_slice::<Value>(body).ok().and_then(|v| {
        v.get("company")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

fn is_uuid_like_str(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Resolves a user/actor ID into a real human display name via `state.auth.store()` so drawing
/// redlines and ECO impact rollups never expose raw user UUIDs.
fn resolve_actor_display_name(
    state: &V2State,
    user_id: &str,
    fallback_name: Option<&str>,
) -> String {
    let trimmed = user_id.trim();
    if !trimmed.is_empty()
        && let Ok(Some(user)) = state.auth.store().get_user_by_id(trimmed)
    {
        let dn = user.display_name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return dn.to_string();
        }
        let email = user.email.trim();
        if !email.is_empty() && !email.eq_ignore_ascii_case("local-owner") {
            return email.to_string();
        }
    }
    if let Some(fb) = fallback_name.map(str::trim)
        && !fb.is_empty()
        && !fb.eq_ignore_ascii_case("local-owner")
        && !is_uuid_like_str(fb)
    {
        return fb.to_string();
    }
    if !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("local-owner")
        && !is_uuid_like_str(trimmed)
    {
        return trimmed.to_string();
    }
    "Team Member".to_string()
}

fn build_member_display_name_map(state: &V2State, tenant: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(members) = crate::v2::auth_routes::load_tenant_members_view(state, tenant) {
        for m in members {
            let dn = m.display_name.trim();
            if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
                map.insert(m.user_id, dn.to_string());
            } else {
                let email = m.email.trim();
                if !email.is_empty() && !email.eq_ignore_ascii_case("local-owner") {
                    map.insert(m.user_id, email.to_string());
                }
            }
        }
    }
    map
}

fn resolve_optional_actor_display_name(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    actor_id: &str,
) -> Option<String> {
    let trimmed = actor_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(name) = member_names.and_then(|m| m.get(trimmed)) {
        let dn = name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if let Ok(Some(user)) = state.auth.store().get_user_by_id(trimmed) {
        let dn = user.display_name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
        let email = user.email.trim();
        if !email.is_empty() && !email.eq_ignore_ascii_case("local-owner") {
            return Some(email.to_string());
        }
    }
    if let AuthMode::LocalSingleOwner {
        owner_user_id,
        owner_display_name,
        ..
    } = state.auth.mode()
        && trimmed == owner_user_id
    {
        let dn = owner_display_name.trim();
        if !dn.is_empty() && !dn.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(dn) {
            return Some(dn.to_string());
        }
    }
    if !trimmed.eq_ignore_ascii_case("local-owner") && !is_uuid_like_str(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

fn serialize_eco_signoff(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    row: &EcoSignoffRow,
) -> Value {
    let stored = row.actor_name.trim();
    let actor_name = if !stored.is_empty()
        && !stored.eq_ignore_ascii_case("local-owner")
        && !is_uuid_like_str(stored)
    {
        Some(stored.to_string())
    } else {
        resolve_optional_actor_display_name(state, member_names, &row.actor_id)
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

fn serialize_eco_checklist_item(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    item: &EcoChecklistItemRow,
) -> Value {
    let completed_by_name = item
        .completed_by
        .as_deref()
        .and_then(|id| resolve_optional_actor_display_name(state, member_names, id));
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

fn fmt_money_2dp(d: Decimal) -> String {
    let rounded = d.round_dp(2);
    if rounded.is_zero() {
        "0.00".to_string()
    } else {
        format!("{:.2}", rounded)
    }
}

// ============================================================================
// Helpers
// ============================================================================

fn resolve_default_plant(
    db: &TenantDb,
    company: &CompanyCode,
    requested: Option<&str>,
) -> Result<PlantId, ApiV2Err> {
    if let Some(p) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(PlantId::new(p));
    }
    let first = db
        .with_reader(|conn| {
            let page = MasterStore::list::<PlantRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(1),
                    ..Default::default()
                },
            )?;
            Ok(page.items.into_iter().next().map(|p| p.data.plant_id))
        })
        .map_err(map_erp_err_v2)?;
    Ok(first.unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

#[derive(Debug, Deserialize)]
pub struct InlineSolidInput {
    pub name: String,
    #[serde(default)]
    pub color: Option<[f64; 3]>,
    pub positions: Vec<[f32; 3]>,
    #[serde(default)]
    pub normals: Vec<[f32; 3]>,
    #[serde(default)]
    pub indices: Vec<u32>,
    #[serde(default)]
    pub faces: Vec<[u32; 2]>,
}

#[derive(Debug, Deserialize)]
pub struct InlineSceneInput {
    #[serde(default)]
    pub digest: String,
    pub solids: Vec<InlineSolidInput>,
    #[serde(default)]
    pub meta: Value,
}

impl InlineSceneInput {
    fn into_scene(self) -> Scene {
        let solids = self
            .solids
            .into_iter()
            .map(|s| {
                let normals = if s.normals.len() == s.positions.len() {
                    s.normals
                } else {
                    vec![[0.0, 0.0, 1.0]; s.positions.len()]
                };
                Solid {
                    name: s.name,
                    color: s.color,
                    positions: s.positions,
                    normals,
                    colors: None,
                    uv: None,
                    indices: s.indices,
                    faces: s.faces,
                    face_sources: None,
                    features: Vec::new(),
                }
            })
            .collect();
        Scene {
            digest: self.digest,
            format: Format::Payload,
            units: Units::Millimetre,
            up: Up::Z,
            solids,
            meta: self.meta,
        }
    }
}

fn resolve_scene(
    state: &V2State,
    tenant: &str,
    inline: Option<InlineSceneInput>,
    path_str: Option<&str>,
    label: &str,
) -> Result<Scene, ApiV2Err> {
    if let Some(scene) = inline {
        return Ok(scene.into_scene());
    }
    let raw_path = path_str
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiV2Err::validation(format!(
                "supply either inline '{label}' Scene JSON or '{label}_path'"
            ))
        })?;
    let path = state.confine_tenant_host_path(tenant, raw_path)?;
    if !path.is_file() {
        return Err(ApiV2Err::not_found(format!(
            "CAD file for '{label}' not found"
        )));
    }
    bomcad_io::load(&path, &LoadOptions::default())
        .map_err(|e| ApiV2Err::validation(format!("failed loading CAD file for '{label}': {e}")))
}

fn parse_opt_decimal(raw: Option<&str>, field: &str) -> Result<Option<Decimal>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s
            .parse::<Decimal>()
            .map(Some)
            .map_err(|_| ApiV2Err::validation(format!("invalid decimal '{s}' for '{field}'"))),
    }
}

fn parse_opt_naive_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => {
            if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
                return Ok(Some(d));
            }
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
                return Ok(Some(dt.date_naive()));
            }
            if s.len() >= 10
                && let Ok(d) = NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d")
            {
                return Ok(Some(d));
            }
            Err(ApiV2Err::validation(format!(
                "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
            )))
        }
    }
}

fn bump_revision_label(current: Option<&str>) -> String {
    let trimmed = current.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return "A".to_string();
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return (n + 1).to_string();
    }
    if trimmed.len() == 1
        && let Some(ch) = trimmed.chars().next()
        && ch.is_ascii_alphabetic()
    {
        let upper = ch.to_ascii_uppercase();
        if upper == 'Z' {
            return "AA".to_string();
        }
        return (((upper as u8) + 1) as char).to_string();
    }
    if trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
        let mut chars: Vec<u8> = trimmed.to_ascii_uppercase().into_bytes();
        let mut carry = true;
        for b in chars.iter_mut().rev() {
            if carry {
                if *b == b'Z' {
                    *b = b'A';
                } else {
                    *b += 1;
                    carry = false;
                }
            }
        }
        if carry {
            chars.insert(0, b'A');
        }
        if let Ok(s) = String::from_utf8(chars) {
            return s;
        }
    }
    format!("{trimmed}.1")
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

fn hydrate_open_purchase_orders(
    db: &TenantDb,
    company: &CompanyCode,
    functional_currency: Currency,
    extra: Vec<PurchaseOrder>,
) -> Result<Vec<PurchaseOrder>, ApiV2Err> {
    let mut purchase_orders = extra;
    let mut seen_po_ids: BTreeSet<String> = purchase_orders.iter().map(|p| p.id.clone()).collect();

    let po_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    for ev in &po_events {
        if seen_po_ids.insert(ev.aggregate_id.clone())
            && let Ok(po) =
                PurchaseOrder::replay_from_store_for_company(db, company, &ev.aggregate_id)
        {
            purchase_orders.push(po);
        }
    }

    let master_pos = list_all_master_cad::<PurchaseOrderRecord>(db, company)?;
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

// ============================================================================
// 1. POST /api/v2/tenants/{tenant}/cad/sync
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CadSyncRequest {
    pub project_root: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/cad/sync`
///
/// Runs [`bomcad_cad_bridge::sync_cad_project_to_tenant_db`] read-only from the CAD project
/// folder into the tenant's SQLite `MasterStore` (`ItemRecord` + `BomRecord` + CAD SHA-256 digests).
pub async fn post_cad_sync(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadSyncRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = resolve_default_plant(&db, &company, req.plant.as_deref())?;
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::WriteDraft)?;

    let root = state.confine_tenant_host_path(&tenant, &req.project_root)?;
    if !root.is_dir() {
        return Err(ApiV2Err::validation(
            "project_root must point to an existing CAD project directory",
        ));
    }

    let report = sync_cad_project_to_tenant_db(&root, company.as_str(), plant.as_str(), &db)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "cad.project_synced",
            "company": company.as_str(),
            "plant": plant.as_str(),
            "project_id": report.project_id,
            "items_created": report.items_created,
            "items_updated": report.items_updated,
            "boms_created": report.boms_created,
            "boms_updated": report.boms_updated,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(report)
}

// ============================================================================
// 2. POST /api/v2/tenants/{tenant}/cad/cnc-analyze
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CncAnalyzeRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub scene: Option<InlineSceneInput>,
    #[serde(default, alias = "path")]
    pub cad_path: Option<String>,
    /// `"mm"`, `"in"`, or `"dual"` (defaults to `"dual"`).
    #[serde(default)]
    pub display_units: Option<String>,
    #[serde(default)]
    pub allowances: Option<StockAllowances>,
}

/// `POST /api/v2/tenants/{tenant}/cad/cnc-analyze`
///
/// Runs [`bomcad_query::analyze_scene`] computing OBB, MRR %, bar-stock billet sizing,
/// holes/pockets, setup count, and multi-alloy mass in `in` / `mm` / `dual` units.
pub async fn post_cad_cnc_analyze(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CncAnalyzeRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let units = match req.display_units.as_deref() {
        None => DisplayUnits::Dual,
        Some(raw) => DisplayUnits::parse(raw).ok_or_else(|| {
            ApiV2Err::validation(format!(
                "invalid display_units '{raw}'; expected 'mm', 'in', or 'dual'"
            ))
        })?,
    };
    let allowances = req.allowances.unwrap_or_default();
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.file_id.as_deref(),
        req.scene,
        req.cad_path.as_deref(),
        "scene",
    )?;

    let analysis = analyze_scene(&scene, units, &allowances);
    ok_v2(analysis)
}

// ============================================================================
// 3. POST /api/v2/tenants/{tenant}/cad/nc-analyze
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct NcAnalyzeRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    /// Raw G-code / `.nc` / `.tap` source text.
    #[serde(default, alias = "gcode")]
    pub source: Option<String>,
    /// Optional path to a `.nc` / `.tap` / `.gcode` file on disk.
    #[serde(default)]
    pub nc_path: Option<String>,
    #[serde(default)]
    pub options: Option<NcAnalysisOptions>,
    /// Optional expected CAD SHA-256 digest to check CAM-vs-CAD staleness.
    #[serde(default)]
    pub expected_cad_sha256: Option<String>,
}

/// `POST /api/v2/tenants/{tenant}/cad/nc-analyze`
///
/// Runs [`bomcad_print::parse_nc_str`] extracting Haas/Fanuc tool table, spindle RPMs,
/// feeds, work offsets (G54..G59 / G154), cycle time, and optional CAD SHA-256 staleness check.
pub async fn post_cad_nc_analyze(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: NcAnalyzeRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let source = if let Some(s) = req.source.filter(|s| !s.trim().is_empty()) {
        s
    } else if let Some(fid) = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (_meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, fid)?;
        String::from_utf8(bytes)
            .map_err(|_| ApiV2Err::validation("stored NC file is not valid UTF-8 text"))?
    } else if let Some(path_str) = req
        .nc_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = state.confine_tenant_host_path(&tenant, path_str)?;
        if !p.is_file() {
            return Err(ApiV2Err::not_found("NC program file not found"));
        }
        std::fs::read_to_string(&p)
            .map_err(|e| ApiV2Err::validation(format!("cannot read NC file: {e}")))?
    } else {
        return Err(ApiV2Err::validation(
            "nc-analyze requires non-empty 'source' text, 'file_id', or 'nc_path'",
        ));
    };

    let options = req.options.unwrap_or_default();
    let analysis = parse_nc_str(&source, &options)
        .map_err(|e| ApiV2Err::validation(format!("NC G-code analysis failed: {e}")))?;

    let staleness = req
        .expected_cad_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|expected| analysis.check_cad_staleness(expected));

    ok_v2(json!({
        "analysis": analysis,
        "staleness": staleness,
    }))
}

// ============================================================================
// 4. POST /api/v2/tenants/{tenant}/cad/compare-eco
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct CompareEcoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default = "default_rev_a")]
    pub from_rev: String,
    #[serde(default = "default_rev_b")]
    pub to_rev: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_eco_reason")]
    pub reason: EcoReason,
    #[serde(default = "default_interchangeability")]
    pub interchangeability: Interchangeability,
    #[serde(default)]
    pub before_scene: Option<InlineSceneInput>,
    #[serde(default)]
    pub after_scene: Option<InlineSceneInput>,
    #[serde(default)]
    pub before_file_id: Option<String>,
    #[serde(default)]
    pub after_file_id: Option<String>,
    #[serde(default)]
    pub before_path: Option<String>,
    #[serde(default)]
    pub after_path: Option<String>,
    #[serde(default)]
    pub before_bom: Vec<RevisionBomLine>,
    #[serde(default)]
    pub after_bom: Vec<RevisionBomLine>,
    #[serde(default)]
    pub before_unit_cost: Option<String>,
    #[serde(default)]
    pub after_unit_cost: Option<String>,
    /// Accepts `"subtractive_cnc"`, `"additive_print"`, `"additive_fff"`, or `"assembly"`.
    #[serde(default)]
    pub process_kind: Option<String>,
    #[serde(default)]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub wip_op_splits: BTreeMap<WorkOrderId, WorkOrderOpSplit>,
    #[serde(default)]
    pub replacement_bar_stock_unit_cost: Option<String>,
    #[serde(default)]
    pub change_order_setup_reprogram_fee: Option<String>,
    #[serde(default)]
    pub change_order_markup_pct: Option<String>,
    /// Optional explicit work orders to include alongside live TenantDb work orders.
    #[serde(default)]
    pub extra_work_orders: Vec<WorkOrder>,
    /// Optional explicit purchase orders to include alongside live TenantDb purchase orders.
    #[serde(default)]
    pub extra_purchase_orders: Vec<PurchaseOrder>,
}

fn default_rev_a() -> String {
    "A".to_string()
}

fn default_rev_b() -> String {
    "B".to_string()
}

fn default_eco_reason() -> EcoReason {
    EcoReason::CustomerRequest
}

fn default_interchangeability() -> Interchangeability {
    Interchangeability::NonInterchangeable
}

fn parse_process_kind(raw: Option<&str>) -> Result<ManufacturingProcessKind, ApiV2Err> {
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
            other => Err(ApiV2Err::validation(format!(
                "invalid process_kind '{other}'; expected subtractive_cnc, additive_fff, additive_print, or assembly"
            ))),
        },
    }
}

/// `POST /api/v2/tenants/{tenant}/cad/compare-eco`
///
/// Runs [`bomcad_compare::compare_scenes_with_fallback`] (matching renamed single-solid/assembly
/// customer revisions by geometric signature) AND live subtractive-CNC ERP ECO blast-radius
/// analysis (`compute_blast_radius`) over the tenant's live `StockLedger`, open POs, and in-flight WOs.
pub async fn post_cad_compare_eco(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CompareEcoRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;
    let plant = resolve_default_plant(&db, &company, req.plant.as_deref())?;
    let process_kind = parse_process_kind(req.process_kind.as_deref())?;

    let before_scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.before_file_id.as_deref(),
        req.before_scene,
        req.before_path.as_deref(),
        "before_scene",
    )?;
    let after_scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.after_file_id.as_deref(),
        req.after_scene,
        req.after_path.as_deref(),
        "after_scene",
    )?;

    let comparison = compare_scenes_with_fallback(&before_scene, &after_scene)
        .map_err(|e| ApiV2Err::validation(format!("3D scene comparison failed: {e}")))?;

    // Hydrate live StockLedger, PurchaseOrders (EventStore + MasterStore), and WorkOrders from TenantDb.
    let stock_ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|c| c.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);

    let purchase_orders =
        hydrate_open_purchase_orders(&db, &company, currency, req.extra_purchase_orders)?;

    let mut work_orders = req.extra_work_orders;
    let mut seen_wo_ids: BTreeSet<WorkOrderId> = work_orders.iter().map(|w| w.id.clone()).collect();
    let mut ops = OpsEngine::new("v2-cad-eco");
    if ops.replay_orders_from_store(db.as_ref(), Some(&company)).is_ok() {
        for wo in ops.work_orders().values() {
            if seen_wo_ids.insert(wo.id.clone()) {
                work_orders.push(wo.clone());
            }
        }
    }

    let part_id = PartId::new(
        req.part_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| after_scene.solids.first().map(|s| s.name.as_str()))
            .or_else(|| before_scene.solids.first().map(|s| s.name.as_str()))
            .unwrap_or("PART-CAD"),
    );
    let eco_id = EcoId::new(
        req.eco_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ECO-COMPARE"),
    );

    let eco = Eco {
        id: eco_id,
        company: company.clone(),
        plant: plant.clone(),
        part_id: part_id.clone(),
        from_rev: Revision::new(&req.from_rev),
        to_rev: Revision::new(&req.to_rev),
        title: req
            .title
            .unwrap_or_else(|| format!("CAD Compare ECO {} ({} -> {})", part_id.as_str(), req.from_rev, req.to_rev)),
        description: req
            .description
            .unwrap_or_else(|| comparison.summary.words.clone()),
        reason: req.reason,
        interchangeability: req.interchangeability,
        status: EcoStatus::Draft,
        wbs_id: None,
        effective_date: Utc::now().date_naive(),
        serial_from: None,
        git_commit: None,
        currency,
        before_bom: req.before_bom,
        after_bom: req.after_bom,
        before_unit_cost: parse_opt_decimal(req.before_unit_cost.as_deref(), "before_unit_cost")?
            .unwrap_or(Decimal::ZERO),
        after_unit_cost: parse_opt_decimal(req.after_unit_cost.as_deref(), "after_unit_cost")?
            .unwrap_or(Decimal::ZERO),
        before_scene: Some(SceneRef::from_scene(
            req.before_path.as_deref().unwrap_or("before"),
            &before_scene,
            None,
        )),
        after_scene: Some(SceneRef::from_scene(
            req.after_path.as_deref().unwrap_or("after"),
            &after_scene,
            None,
        )),
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: principal.actor.id.clone(),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: None,
        approved_at: None,
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let options = BlastRadiusOptions {
        process_kind,
        affected_op_seq: req.affected_op_seq,
        wip_op_splits: req.wip_op_splits,
        replacement_bar_stock_unit_cost: parse_opt_decimal(
            req.replacement_bar_stock_unit_cost.as_deref(),
            "replacement_bar_stock_unit_cost",
        )?,
        change_order_setup_reprogram_fee: parse_opt_decimal(
            req.change_order_setup_reprogram_fee.as_deref(),
            "change_order_setup_reprogram_fee",
        )?,
        change_order_markup_pct: parse_opt_decimal(
            req.change_order_markup_pct.as_deref(),
            "change_order_markup_pct",
        )?,
        use_name_fallback_compare: true,
        ..BlastRadiusOptions::default()
    };

    let mut blast_input = BlastRadiusInput::with_scenes(
        &before_scene,
        &after_scene,
        &stock_ledger,
        &purchase_orders,
        &work_orders,
    );
    blast_input.options = options;

    let blast_radius = compute_blast_radius(&eco, &blast_input).map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": company.as_str(),
        "plant": plant.as_str(),
        "compare_summary": comparison.summary,
        "compare_ms": comparison.ms,
        "computed_solids": comparison.computed,
        "blast_radius": blast_radius,
    }))
}

// ============================================================================
// 5. SHA-256 Content-Addressed Tenant File Vault + SolidWorks PDM Lifecycle + 2D Balloons
// ============================================================================

fn tenant_file_to_meta_json(
    state: &V2State,
    member_names: Option<&BTreeMap<String, String>>,
    row: &TenantFileRow,
    tenant: &str,
) -> Value {
    let checked_out_by_name = row
        .checked_out_by
        .as_deref()
        .and_then(|id| resolve_optional_actor_display_name(state, member_names, id));
    json!({
        "file_id": row.file_id,
        "company": row.company.as_str(),
        "sha256": row.sha256,
        "filename": row.filename,
        "mime_type": row.mime_type,
        "size_bytes": row.size_bytes,
        "url": format!("/api/v2/tenants/{tenant}/files/{}", row.file_id),
        "linked_entity_kind": row.linked_entity_kind,
        "linked_entity_id": row.linked_entity_id,
        "uploaded_by": row.uploaded_by,
        "uploaded_at": row.created_at,
        "doc_number": row.doc_number,
        "revision": row.revision,
        "pdm_state": row.pdm_state,
        "checked_out_by": row.checked_out_by,
        "checked_out_by_name": checked_out_by_name,
        "checked_out_at": row.checked_out_at,
        "supersedes_file_id": row.supersedes_file_id,
        "eco_id": row.eco_id,
    })
}

fn normalize_pdm_state(raw: &str) -> Result<String, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "in_work" | "in-work" | "work" | "draft" => Ok("in_work".to_string()),
        "pending_approval"
        | "pending-approval"
        | "in_review"
        | "in-review"
        | "under_review"
        | "under-review"
        | "review" => Ok("pending_approval".to_string()),
        "released" | "approved" => Ok("released".to_string()),
        "obsolete" | "archived" => Ok("obsolete".to_string()),
        other => Err(ApiV2Err::validation(format!(
            "invalid PDM lifecycle state '{other}'; expected in_work, pending_approval, released, or obsolete"
        ))),
    }
}

fn sanitize_filename(raw: &str) -> Result<String, ApiV2Err> {
    let base = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." {
        return Err(ApiV2Err::validation("filename must not be empty or traverse directories"));
    }
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('.').is_empty() {
        return Err(ApiV2Err::validation("invalid filename"));
    }
    Ok(cleaned)
}

fn decode_base64_flex(input: &str) -> Result<Vec<u8>, ApiV2Err> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }

    let stripped = match input.trim().split_once(";base64,") {
        Some((_, rest)) => rest,
        None => input.trim(),
    };
    let mut cleaned: Vec<u8> = stripped
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(ApiV2Err::validation("content_base64 must not be empty"));
    }
    while !cleaned.len().is_multiple_of(4) {
        cleaned.push(b'=');
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = (idx + 1) * 4 == cleaned.len();
        let a = val(chunk[0]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        let b = val(chunk[1]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(ApiV2Err::validation("malformed base64 padding"));
            }
            out.push((a << 2) | (b >> 4));
        } else {
            let c = val(chunk[2]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
            out.push((a << 2) | (b >> 4));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err(ApiV2Err::validation("malformed base64 padding"));
                }
                out.push((b << 4) | (c >> 2));
            } else {
                let d = val(chunk[3]).ok_or_else(|| ApiV2Err::validation("invalid base64 character"))?;
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

fn ensure_tenant_files_dir(state: &V2State, tenant: &str) -> Result<PathBuf, ApiV2Err> {
    let dir = state
        .tenants
        .tenant_dir(tenant)
        .map_err(map_erp_err_v2)?
        .join("files");
    std::fs::create_dir_all(&dir)
        .map_err(|e| ApiV2Err::internal(format!("creating tenant files dir: {e}")))?;
    dir.canonicalize()
        .map_err(|e| ApiV2Err::internal(format!("canonicalizing tenant files dir: {e}")))
}

fn load_tenant_file_row(
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> Result<TenantFileRow, ApiV2Err> {
    let row_opt = db
        .get_tenant_file(file_id)
        .map_err(map_erp_err_v2)?
        .filter(|r| r.company == *company);
    row_opt.ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))
}

fn read_tenant_file_bytes(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> Result<(TenantFileRow, Vec<u8>), ApiV2Err> {
    let row = load_tenant_file_row(db, company, file_id)?;
    let files_root = ensure_tenant_files_dir(state, tenant)?;
    if row.storage_rel_path.contains("..") || row.storage_rel_path.starts_with('/') || row.storage_rel_path.starts_with('\\') {
        return Err(ApiV2Err::forbidden("invalid stored file path"));
    }
    let tenant_root = state
        .tenants
        .tenant_dir(tenant)
        .map_err(map_erp_err_v2)?
        .canonicalize()
        .map_err(|e| ApiV2Err::internal(format!("canonicalizing tenant dir: {e}")))?;
    let full = tenant_root.join(&row.storage_rel_path);
    let canon = full
        .canonicalize()
        .map_err(|_| ApiV2Err::not_found(format!("stored content for file '{file_id}' not found")))?;
    if !canon.starts_with(&files_root) {
        return Err(ApiV2Err::forbidden("file path escapes tenant files vault"));
    }
    let bytes = std::fs::read(&canon)
        .map_err(|e| ApiV2Err::internal(format!("reading tenant file '{file_id}': {e}")))?;
    Ok((row, bytes))
}

fn load_scene_from_bytes(bytes: &[u8], filename: &str) -> Result<Scene, ApiV2Err> {
    let lower = filename.to_ascii_lowercase();
    let suffix = if lower.ends_with(".gcode.3mf") {
        ".3mf"
    } else if let Some(dot) = lower.rfind('.') {
        &lower[dot..]
    } else {
        ".mesh"
    };
    let mut tmp = tempfile::Builder::new()
        .prefix("bomcad-cad-")
        .suffix(suffix)
        .tempfile()
        .map_err(|e| ApiV2Err::internal(format!("creating temp CAD file: {e}")))?;
    tmp.write_all(bytes)
        .map_err(|e| ApiV2Err::internal(format!("writing temp CAD file: {e}")))?;
    tmp.flush()
        .map_err(|e| ApiV2Err::internal(format!("flushing temp CAD file: {e}")))?;
    bomcad_io::load(tmp.path(), &LoadOptions::default())
        .map_err(|e| ApiV2Err::validation(format!("failed decoding CAD model '{filename}': {e}")))
}

#[allow(clippy::too_many_arguments)]
fn resolve_scene_with_file_id(
    state: &V2State,
    tenant: &str,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: Option<&str>,
    inline: Option<InlineSceneInput>,
    path_str: Option<&str>,
    label: &str,
) -> Result<Scene, ApiV2Err> {
    if let Some(scene) = inline {
        return Ok(scene.into_scene());
    }
    if let Some(fid) = file_id.map(str::trim).filter(|s| !s.is_empty()) {
        let (meta, bytes) = read_tenant_file_bytes(state, tenant, db, company, fid)?;
        return load_scene_from_bytes(&bytes, &meta.filename);
    }
    resolve_scene(state, tenant, None, path_str, label)
}

#[derive(Debug, Deserialize)]
struct UploadTenantFileBody {
    #[serde(default)]
    company: Option<String>,
    filename: String,
    #[serde(default = "default_octet_stream")]
    mime_type: String,
    content_base64: String,
    #[serde(default)]
    linked_entity_kind: Option<String>,
    #[serde(default)]
    linked_entity_id: Option<String>,
    #[serde(default)]
    doc_number: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    pdm_state: Option<String>,
    #[serde(default)]
    supersedes_file_id: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    doc_kind: Option<String>,
    #[serde(default)]
    parent_file_ids: Vec<String>,
    #[serde(default)]
    child_file_ids: Vec<String>,
}

fn default_octet_stream() -> String {
    "application/octet-stream".to_string()
}

fn is_valid_certified_mtr(
    filename: &str,
    content_type: &str,
    doc_kind: Option<&str>,
    linked_entity_kind: Option<&str>,
) -> bool {
    if is_cad_model_filename(filename) {
        return false;
    }
    let is_pdf = filename.trim().to_ascii_lowercase().ends_with(".pdf")
        || content_type.trim().to_ascii_lowercase().contains("pdf");
    if !is_pdf {
        return false;
    }
    let linked_kind = linked_entity_kind
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let valid_linked_entity = matches!(
        linked_kind.as_deref(),
        Some("work_order" | "lot" | "receipt")
    );
    if !valid_linked_entity {
        return false;
    }
    let doc_kind_trimmed = doc_kind.map(str::trim).filter(|s| !s.is_empty());
    let explicit_mtr = doc_kind_trimmed.is_some_and(|k| k.eq_ignore_ascii_case("mtr"));
    let legacy_work_order_pdf =
        doc_kind_trimmed.is_none() && linked_kind.as_deref() == Some("work_order");
    explicit_mtr || legacy_work_order_pdf
}

#[derive(Debug, Default, Deserialize)]
struct ListTenantFilesQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    linked_entity_kind: Option<String>,
    #[serde(default)]
    linked_entity_id: Option<String>,
    #[serde(default)]
    pdm_state: Option<String>,
    #[serde(default)]
    doc_number: Option<String>,
}

async fn post_tenant_file(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: UploadTenantFileBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let filename = sanitize_filename(&req.filename)?;
    let mime_type = if req.mime_type.trim().is_empty() {
        default_octet_stream()
    } else {
        req.mime_type.trim().to_string()
    };

    let is_certified_mtr_upload = is_valid_certified_mtr(
        &filename,
        &mime_type,
        req.doc_kind.as_deref(),
        req.linked_entity_kind.as_deref(),
    );
    let pdm_state = match req.pdm_state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let st = normalize_pdm_state(raw)?;
            if st == "released" {
                let qa_allowed_mtr = is_certified_mtr_upload
                    && principal.actor.has_permission(Permission::ManageQuality);
                if !qa_allowed_mtr {
                    enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;
                    return Err(ApiV2Err {
                        status: StatusCode::BAD_REQUEST,
                        code: "PDM_DIRECT_RELEASE_FORBIDDEN",
                        message: "Files cannot be uploaded directly into Released state; start in In Work and release via Pending Approval / ECO".to_string(),
                        details: json!({ "pdm_state": st }),
                    });
                }
            }
            st
        }
        None => "in_work".to_string(),
    };

    let bytes = decode_base64_flex(&req.content_base64)?;
    if bytes.len() > MAX_TENANT_FILE_BYTES {
        return Err(ApiV2Err::validation(format!(
            "file exceeds maximum allowed size of {} bytes",
            MAX_TENANT_FILE_BYTES
        )));
    }
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let files_dir = ensure_tenant_files_dir(&state, &tenant)?;
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        std::fs::write(&blob_path, &bytes)
            .map_err(|e| ApiV2Err::internal(format!("persisting tenant file blob: {e}")))?;
    }
    let storage_rel_path = format!("files/{sha256}");

    let seq = db
        .next_sequence(&format!("FILE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let file_id = format!("FILE-{seq:06}");
    let size_bytes = bytes.len() as u64;
    let now = Utc::now().to_rfc3339();
    let trim_opt = |opt: Option<String>| -> Option<String> {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let linked_kind = trim_opt(req.linked_entity_kind);
    let linked_id = trim_opt(req.linked_entity_id);
    let doc_number = trim_opt(req.doc_number);
    let revision = trim_opt(req.revision);
    let supersedes_file_id = trim_opt(req.supersedes_file_id);
    let eco_id = trim_opt(req.eco_id);

    let row = TenantFileRow {
        file_id: file_id.clone(),
        company: company.clone(),
        filename,
        mime_type,
        sha256: sha256.clone(),
        size_bytes,
        storage_rel_path,
        linked_entity_kind: linked_kind,
        linked_entity_id: linked_id,
        uploaded_by: principal.actor.id.clone(),
        created_at: now,
        doc_number,
        revision,
        pdm_state,
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id,
        eco_id,
    };

    db.insert_tenant_file(&row).map_err(map_erp_err_v2)?;

    let parent_file_ids: Vec<String> = req
        .parent_file_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != &file_id)
        .collect();
    let child_file_ids: Vec<String> = req
        .child_file_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != &file_id)
        .collect();
    if !parent_file_ids.is_empty() || !child_file_ids.is_empty() {
        let ref_ev = EventEnvelope::new(
            company.clone(),
            None,
            &principal.actor.id,
            CAD_WRITER_ID,
            "file",
            &file_id,
            "pdm.references_linked",
            json!({
                "file_id": file_id,
                "parent_file_ids": parent_file_ids,
                "child_file_ids": child_file_ids,
            }),
        );
        db.append(&[ref_ev]).map_err(map_erp_err_v2)?;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.uploaded",
            "company": company.as_str(),
            "file_id": file_id,
            "sha256": sha256,
            "actor": principal.actor.id,
        }),
    );

    created_v2(tenant_file_to_meta_json(&state, None, &row, &tenant))
}

async fn get_tenant_files(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListTenantFilesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let kind_filter = query
        .linked_entity_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let id_filter = query
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let state_filter = query
        .pdm_state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_pdm_state(s).unwrap_or_else(|_| s.to_string()));
    let doc_filter = query
        .doc_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let rows = db
        .list_tenant_files(&company, id_filter)
        .map_err(map_erp_err_v2)?;

    let member_names = build_member_display_name_map(&state, &tenant);
    let files: Vec<Value> = rows
        .into_iter()
        .filter(|r| kind_filter.is_none_or(|k| r.linked_entity_kind.as_deref() == Some(k)))
        .filter(|r| {
            state_filter
                .as_deref()
                .is_none_or(|s| r.pdm_state.eq_ignore_ascii_case(s))
        })
        .filter(|r| doc_filter.is_none_or(|d| r.doc_number.as_deref() == Some(d)))
        .map(|r| tenant_file_to_meta_json(&state, Some(&member_names), &r, &tenant))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "files": files,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct CompanyOnlyQuery {
    #[serde(default)]
    company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct FileCheckoutBody {
    #[serde(default)]
    company: Option<String>,
}

async fn post_file_checkout(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FileCheckoutBody = if body.is_empty() {
        FileCheckoutBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let row = load_tenant_file_row(&db, &company, &file_id)?;
    if row.pdm_state.eq_ignore_ascii_case("released") {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PDM_RELEASED_IMMUTABLE",
            message: format!(
                "Released file '{}' is immutable and cannot be checked out — create a new revision instead",
                file_id
            ),
            details: json!({
                "file_id": file_id,
                "pdm_state": row.pdm_state,
                "revision": row.revision,
            }),
        });
    }
    if let Some(ref holder) = row.checked_out_by
        && holder != &principal.user_id
    {
        let holder_label = resolve_optional_actor_display_name(&state, None, holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(ApiV2Err::conflict(format!(
            "File '{}' is already checked out by '{}'",
            file_id, holder_label
        )));
    }

    let now = Utc::now().to_rfc3339();
    let updated = db
        .update_file_pdm_fields(
            &file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(Some(principal.user_id.clone())),
                checked_out_at: Some(Some(now)),
                ..Default::default()
            },
        )
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))?;

    let member_names = build_member_display_name_map(&state, &tenant);
    let checked_out_by_name =
        resolve_optional_actor_display_name(&state, Some(&member_names), &principal.user_id);
    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.checked_out",
            "company": company.as_str(),
            "file_id": file_id,
            "checked_out_by": principal.user_id,
            "checked_out_by_name": checked_out_by_name,
        }),
    );

    ok_v2(json!({
        "file": tenant_file_to_meta_json(&state, Some(&member_names), &updated, &tenant),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct FileCheckinBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    increment_revision: Option<bool>,
    #[serde(default)]
    doc_number: Option<String>,
    #[serde(default)]
    supersedes_file_id: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    content_base64: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

async fn post_file_checkin(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FileCheckinBody = if body.is_empty() {
        FileCheckinBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let row = load_tenant_file_row(&db, &company, &file_id)?;
    if row.pdm_state.eq_ignore_ascii_case("released") {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PDM_RELEASED_IMMUTABLE",
            message: format!(
                "Released file '{}' is immutable and cannot be checked in or modified in place — create a new revision instead",
                file_id
            ),
            details: json!({
                "file_id": file_id,
                "pdm_state": row.pdm_state,
                "revision": row.revision,
            }),
        });
    }
    if let Some(ref holder) = row.checked_out_by
        && holder != &principal.user_id
        && !principal.actor.roles.contains(&Role::Admin)
    {
        let holder_label = resolve_optional_actor_display_name(&state, None, holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(ApiV2Err::conflict(format!(
            "File '{}' is checked out by '{}'; only the lock holder or an Admin can check it in",
            file_id, holder_label
        )));
    }

    let next_rev = match req.revision.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => Some(r.to_string()),
        None if req.increment_revision.unwrap_or(false) => {
            Some(bump_revision_label(row.revision.as_deref()))
        }
        None => row.revision.clone(),
    };
    let next_doc_number = req
        .doc_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| row.doc_number.clone());
    let next_eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| row.eco_id.clone());

    // If new content bytes are supplied during check-in, create a superseding revision file row
    // linked via `supersedes_file_id` and release the lock on the prior revision.
    if let Some(raw_b64) = req
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let bytes = decode_base64_flex(raw_b64)?;
        if bytes.len() > MAX_TENANT_FILE_BYTES {
            return Err(ApiV2Err::validation(format!(
                "file exceeds maximum allowed size of {} bytes",
                MAX_TENANT_FILE_BYTES
            )));
        }
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        let files_dir = ensure_tenant_files_dir(&state, &tenant)?;
        let blob_path = files_dir.join(&sha256);
        if !blob_path.exists() {
            std::fs::write(&blob_path, &bytes)
                .map_err(|e| ApiV2Err::internal(format!("persisting checked-in file blob: {e}")))?;
        }
        let filename = match req.filename.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => sanitize_filename(name)?,
            None => row.filename.clone(),
        };
        let mime_type = req
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| row.mime_type.clone());
        let seq = db
            .next_sequence(&format!("FILE-{}", company.as_str()))
            .map_err(map_erp_err_v2)?;
        let new_file_id = format!("FILE-{seq:06}");
        let now = Utc::now().to_rfc3339();
        let storage_rel_path = format!("files/{sha256}");
        let new_row = TenantFileRow {
            file_id: new_file_id.clone(),
            company: company.clone(),
            filename,
            mime_type,
            sha256,
            size_bytes: bytes.len() as u64,
            storage_rel_path,
            linked_entity_kind: row.linked_entity_kind.clone(),
            linked_entity_id: row.linked_entity_id.clone(),
            uploaded_by: principal.actor.id.clone(),
            created_at: now,
            doc_number: next_doc_number,
            revision: next_rev.or_else(|| Some(bump_revision_label(row.revision.as_deref()))),
            pdm_state: "in_work".to_string(),
            checked_out_by: None,
            checked_out_at: None,
            supersedes_file_id: Some(file_id.clone()),
            eco_id: next_eco_id,
        };
        db.insert_tenant_file(&new_row).map_err(map_erp_err_v2)?;
        let _ = db
            .update_file_pdm_fields(
                &file_id,
                &FilePdmFieldsUpdate {
                    checked_out_by: Some(None),
                    checked_out_at: Some(None),
                    ..Default::default()
                },
            )
            .map_err(map_erp_err_v2)?;

        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "files.checked_in",
                "company": company.as_str(),
                "file_id": new_file_id,
                "supersedes_file_id": file_id,
                "note": req.note,
                "actor": principal.user_id,
            }),
        );

        return ok_v2(json!({
            "file": tenant_file_to_meta_json(&state, None, &new_row, &tenant),
            "superseded_file_id": file_id,
        }));
    }

    let next_supersedes = req
        .supersedes_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Some(s.to_string()));

    let updated = db
        .update_file_pdm_fields(
            &file_id,
            &FilePdmFieldsUpdate {
                doc_number: next_doc_number.map(Some),
                revision: Some(next_rev),
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                supersedes_file_id: next_supersedes,
                eco_id: next_eco_id.map(Some),
                ..Default::default()
            },
        )
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.checked_in",
            "company": company.as_str(),
            "file_id": file_id,
            "revision": updated.revision,
            "note": req.note,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "file": tenant_file_to_meta_json(&state, None, &updated, &tenant),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct FileReviseBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

async fn post_file_revise(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FileReviseBody = if body.is_empty() {
        FileReviseBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let row = load_tenant_file_row(&db, &company, &file_id)?;
    if !row.pdm_state.eq_ignore_ascii_case("released")
        && !row.pdm_state.eq_ignore_ascii_case("obsolete")
    {
        return Err(ApiV2Err::validation(format!(
            "File '{}' is currently '{}' — only released or obsolete files can be revised into a new revision",
            file_id, row.pdm_state
        )));
    }

    let next_rev = match req.revision.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => r.to_string(),
        None => bump_revision_label(row.revision.as_deref().or(Some("A"))),
    };
    let next_eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| row.eco_id.clone());

    let seq = db
        .next_sequence(&format!("FILE-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let new_file_id = format!("FILE-{seq:06}");
    let now = Utc::now().to_rfc3339();

    let new_row = TenantFileRow {
        file_id: new_file_id.clone(),
        company: company.clone(),
        filename: row.filename.clone(),
        mime_type: row.mime_type.clone(),
        sha256: row.sha256.clone(),
        size_bytes: row.size_bytes,
        storage_rel_path: row.storage_rel_path.clone(),
        linked_entity_kind: row.linked_entity_kind.clone(),
        linked_entity_id: row.linked_entity_id.clone(),
        uploaded_by: principal.actor.id.clone(),
        created_at: now,
        doc_number: row.doc_number.clone(),
        revision: Some(next_rev.clone()),
        pdm_state: "in_work".to_string(),
        checked_out_by: None,
        checked_out_at: None,
        supersedes_file_id: Some(file_id.clone()),
        eco_id: next_eco_id,
    };
    db.insert_tenant_file(&new_row).map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &new_file_id,
        "files.revised",
        json!({
            "file_id": new_file_id,
            "supersedes_file_id": file_id,
            "previous_revision": row.revision,
            "revision": next_rev,
            "pdm_state": "in_work",
            "note": req.note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.revised",
            "company": company.as_str(),
            "file_id": new_row.file_id,
            "supersedes_file_id": file_id,
            "revision": new_row.revision,
            "actor": principal.user_id,
        }),
    );

    created_v2(json!({
        "file": tenant_file_to_meta_json(&state, None, &new_row, &tenant),
        "revised_from_file_id": file_id,
    }))
}

#[derive(Debug, Deserialize)]
struct FileTransitionBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(alias = "state", alias = "pdm_state")]
    to_state: String,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    doc_kind: Option<String>,
}

async fn post_file_transition(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FileTransitionBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    enforce_pdm_write(&principal, &company)?;

    let target_state = normalize_pdm_state(&req.to_state)?;
    let row = load_tenant_file_row(&db, &company, &file_id)?;
    let prev_state = row.pdm_state.clone();
    let is_mtr = is_valid_certified_mtr(
        &row.filename,
        &row.mime_type,
        req.doc_kind.as_deref(),
        row.linked_entity_kind.as_deref(),
    );

    if prev_state.eq_ignore_ascii_case("obsolete") {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PDM_OBSOLETE_TERMINAL",
            message: "Obsolete files are terminal — use Revise to create a new revision"
                .to_string(),
            details: json!({
                "file_id": file_id,
                "previous_state": prev_state,
                "target_state": target_state,
            }),
        });
    }

    if target_state == "released" {
        let qa_allowed_mtr =
            is_mtr && principal.actor.has_permission(Permission::ManageQuality);
        if !qa_allowed_mtr {
            enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;
        }
    } else if prev_state.eq_ignore_ascii_case("released") && target_state == "obsolete" {
        enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;
    }

    if target_state == "released" && row.checked_out_by.is_some() {
        return Err(ApiV2Err::validation("Check in file before releasing"));
    }
    if prev_state.eq_ignore_ascii_case("in_work") && target_state == "released" && !is_mtr {
        return Err(ApiV2Err::validation(
            "Files must be submitted for review (in_review) before release",
        ));
    }
    if prev_state.eq_ignore_ascii_case("released")
        && target_state != "obsolete"
        && target_state != "released"
    {
        return Err(ApiV2Err {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "PDM_RELEASED_IMMUTABLE",
            message: format!(
                "Released file '{}' cannot transition back to '{}' — create a new revision instead",
                file_id, target_state
            ),
            details: json!({
                "file_id": file_id,
                "previous_state": prev_state,
                "target_state": target_state,
            }),
        });
    }

    if let Some(ref holder) = row.checked_out_by
        && holder != &principal.user_id
        && target_state == "pending_approval"
    {
        let holder_label = resolve_optional_actor_display_name(&state, None, holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(ApiV2Err::conflict(format!(
            "File '{}' is checked out by '{}'; check it in before transitioning to '{}'",
            file_id, holder_label, target_state
        )));
    }

    let clear_lock = target_state == "released" || target_state == "obsolete";
    let eco_patch = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Some(s.to_string()));

    let updated = db
        .update_file_pdm_fields(
            &file_id,
            &FilePdmFieldsUpdate {
                pdm_state: Some(target_state.clone()),
                checked_out_by: if clear_lock { Some(None) } else { None },
                checked_out_at: if clear_lock { Some(None) } else { None },
                eco_id: eco_patch,
                ..Default::default()
            },
        )
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &file_id,
        "files.transitioned",
        json!({
            "file_id": file_id,
            "previous_state": prev_state,
            "pdm_state": target_state,
            "eco_id": updated.eco_id,
            "note": req.note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.transitioned",
            "company": company.as_str(),
            "file_id": file_id,
            "previous_state": prev_state,
            "pdm_state": target_state,
            "actor": principal.user_id,
        }),
    );

    let member_names = build_member_display_name_map(&state, &tenant);
    ok_v2(json!({
        "file": tenant_file_to_meta_json(&state, Some(&member_names), &updated, &tenant),
        "previous_state": prev_state,
        "pdm_state": updated.pdm_state,
    }))
}

async fn get_file_history(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let _ = load_tenant_file_row(&db, &company, &file_id)?;
    let rows = db
        .list_file_history(&company, &file_id)
        .map_err(map_erp_err_v2)?;
    let member_names = build_member_display_name_map(&state, &tenant);
    let history: Vec<Value> = rows
        .iter()
        .map(|r| tenant_file_to_meta_json(&state, Some(&member_names), r, &tenant))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "history": history,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct FileForceUnlockBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

async fn post_file_undo_checkout(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FileCheckoutBody = if body.is_empty() {
        FileCheckoutBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let row = load_tenant_file_row(&db, &company, &file_id)?;
    let Some(holder) = row.checked_out_by.clone() else {
        return Err(ApiV2Err::conflict(format!(
            "File '{}' is not currently checked out",
            file_id
        )));
    };
    if holder != principal.user_id && !principal.actor.has_permission(Permission::Admin) {
        let holder_label = resolve_optional_actor_display_name(&state, None, &holder)
            .unwrap_or_else(|| "another team member".to_string());
        return Err(ApiV2Err::forbidden(format!(
            "File '{}' is checked out by '{}'; only the lock holder or an Admin can undo check-out",
            file_id, holder_label
        )));
    }

    let updated = db
        .update_file_pdm_fields(
            &file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                ..Default::default()
            },
        )
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &file_id,
        "pdm.checkout_undone",
        json!({
            "file_id": file_id,
            "previous_holder": holder,
            "undone_by": principal.user_id,
            "revision": updated.revision,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "files.checkout_undone",
            "company": company.as_str(),
            "file_id": file_id,
            "previous_holder": holder,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "file": tenant_file_to_meta_json(&state, None, &updated, &tenant),
        "previous_holder": holder,
        "undone_by": principal.user_id,
    }))
}

async fn post_file_force_unlock(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FileForceUnlockBody = if body.is_empty() {
        FileForceUnlockBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::Admin)?;

    let row = load_tenant_file_row(&db, &company, &file_id)?;
    let Some(previous_holder) = row.checked_out_by.clone() else {
        return Err(ApiV2Err::conflict(format!(
            "File '{}' is not currently checked out",
            file_id
        )));
    };
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Administrative force unlock")
        .to_string();

    let updated = db
        .update_file_pdm_fields(
            &file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(None),
                checked_out_at: Some(None),
                ..Default::default()
            },
        )
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("file '{file_id}' not found")))?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &file_id,
        "pdm.force_unlocked",
        json!({
            "file_id": file_id,
            "previous_holder": previous_holder,
            "previous_checked_out_at": row.checked_out_at,
            "unlocked_by": principal.user_id,
            "unlocked_by_name": principal.display_name,
            "reason": reason,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "pdm.force_unlocked",
            "company": company.as_str(),
            "file_id": file_id,
            "previous_holder": previous_holder,
            "reason": reason,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "file": tenant_file_to_meta_json(&state, None, &updated, &tenant),
        "previous_holder": previous_holder,
        "unlocked_by": principal.user_id,
        "reason": reason,
    }))
}

async fn get_file_references(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let row = load_tenant_file_row(&db, &company, &file_id)?;
    let all_files = db
        .list_tenant_files(&company, None)
        .map_err(map_erp_err_v2)?;
    let file_by_id: BTreeMap<String, &TenantFileRow> = all_files
        .iter()
        .map(|f| (f.file_id.clone(), f))
        .collect();
    let mut files_by_part: BTreeMap<String, Vec<&TenantFileRow>> = BTreeMap::new();
    for f in &all_files {
        if let Some(ref lid) = f.linked_entity_id
            && !lid.trim().is_empty()
        {
            files_by_part.entry(lid.clone()).or_default().push(f);
        }
    }

    let mut explicit_children: BTreeSet<String> = BTreeSet::new();
    let mut explicit_parents: BTreeSet<String> = BTreeSet::new();
    let ref_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("file".to_string()),
            event_type: Some("pdm.references_linked".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    for ev in &ref_events {
        let ev_fid = ev
            .payload
            .get("file_id")
            .and_then(Value::as_str)
            .unwrap_or(&ev.aggregate_id);
        let parents: Vec<&str> = ev
            .payload
            .get("parent_file_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let children: Vec<&str> = ev
            .payload
            .get("child_file_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if ev_fid == file_id {
            for c in children {
                if c != file_id {
                    explicit_children.insert(c.to_string());
                }
            }
            for p in parents {
                if p != file_id {
                    explicit_parents.insert(p.to_string());
                }
            }
        } else {
            if parents.iter().any(|p| *p == file_id) {
                explicit_children.insert(ev_fid.to_string());
            }
            if children.iter().any(|c| *c == file_id) {
                explicit_parents.insert(ev_fid.to_string());
            }
        }
    }

    let mut contains: Vec<Value> = Vec::new();
    let mut where_used: Vec<Value> = Vec::new();
    let mut seen_contains: BTreeSet<(Option<String>, String)> = BTreeSet::new();
    let mut seen_where_used: BTreeSet<(Option<String>, String)> = BTreeSet::new();

    if let Some(ref part_id) = row.linked_entity_id
        && !part_id.trim().is_empty()
    {
        let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
        let matching_parent_boms: Vec<&BomRecord> = {
            let exact_rev: Vec<&BomRecord> = boms
                .iter()
                .filter(|b| {
                    b.parent_item_id.as_str() == part_id.as_str()
                        && row
                            .revision
                            .as_deref()
                            .is_some_and(|rev| b.revision.as_str().eq_ignore_ascii_case(rev))
                })
                .collect();
            if !exact_rev.is_empty() {
                exact_rev
            } else {
                boms.iter()
                    .filter(|b| b.parent_item_id.as_str() == part_id.as_str())
                    .collect()
            }
        };

        for bom in matching_parent_boms {
            for line in &bom.lines {
                let child_part = line.component_item_id.as_str().to_string();
                if let Some(child_files) = files_by_part.get(&child_part) {
                    for cf in child_files {
                        if cf.file_id == file_id {
                            continue;
                        }
                        if seen_contains.insert((Some(cf.file_id.clone()), child_part.clone())) {
                            contains.push(json!({
                                "source": "bom",
                                "bom_id": bom.id,
                                "bom_revision": bom.revision.as_str(),
                                "part_id": child_part,
                                "qty_per": line.qty_per.to_string(),
                                "unit": line.unit,
                                "file_id": cf.file_id,
                                "filename": cf.filename,
                                "revision": cf.revision,
                                "pdm_state": cf.pdm_state,
                                "url": format!("/api/v2/tenants/{tenant}/files/{}", cf.file_id),
                            }));
                        }
                    }
                } else if seen_contains.insert((None, child_part.clone())) {
                    contains.push(json!({
                        "source": "bom",
                        "bom_id": bom.id,
                        "bom_revision": bom.revision.as_str(),
                        "part_id": child_part,
                        "qty_per": line.qty_per.to_string(),
                        "unit": line.unit,
                        "file_id": null,
                        "filename": null,
                        "revision": null,
                        "pdm_state": null,
                        "url": null,
                    }));
                }
            }
        }

        for bom in &boms {
            for line in &bom.lines {
                if line.component_item_id.as_str() != part_id.as_str() {
                    continue;
                }
                let parent_part = bom.parent_item_id.as_str().to_string();
                if let Some(parent_files) = files_by_part.get(&parent_part) {
                    for pf in parent_files {
                        if pf.file_id == file_id {
                            continue;
                        }
                        if seen_where_used.insert((Some(pf.file_id.clone()), parent_part.clone())) {
                            where_used.push(json!({
                                "source": "bom",
                                "bom_id": bom.id,
                                "bom_revision": bom.revision.as_str(),
                                "part_id": parent_part,
                                "qty_per": line.qty_per.to_string(),
                                "unit": line.unit,
                                "file_id": pf.file_id,
                                "filename": pf.filename,
                                "revision": pf.revision,
                                "pdm_state": pf.pdm_state,
                                "url": format!("/api/v2/tenants/{tenant}/files/{}", pf.file_id),
                            }));
                        }
                    }
                } else if seen_where_used.insert((None, parent_part.clone())) {
                    where_used.push(json!({
                        "source": "bom",
                        "bom_id": bom.id,
                        "bom_revision": bom.revision.as_str(),
                        "part_id": parent_part,
                        "qty_per": line.qty_per.to_string(),
                        "unit": line.unit,
                        "file_id": null,
                        "filename": null,
                        "revision": null,
                        "pdm_state": null,
                        "url": null,
                    }));
                }
            }
        }
    }

    for cid in explicit_children {
        if let Some(cf) = file_by_id.get(&cid) {
            let pid = cf.linked_entity_id.clone().unwrap_or_default();
            if seen_contains.insert((Some(cf.file_id.clone()), pid.clone())) {
                contains.push(json!({
                    "source": "explicit_reference",
                    "part_id": cf.linked_entity_id,
                    "file_id": cf.file_id,
                    "filename": cf.filename,
                    "revision": cf.revision,
                    "pdm_state": cf.pdm_state,
                    "url": format!("/api/v2/tenants/{tenant}/files/{}", cf.file_id),
                }));
            }
        }
    }
    for pid_file in explicit_parents {
        if let Some(pf) = file_by_id.get(&pid_file) {
            let pid = pf.linked_entity_id.clone().unwrap_or_default();
            if seen_where_used.insert((Some(pf.file_id.clone()), pid.clone())) {
                where_used.push(json!({
                    "source": "explicit_reference",
                    "part_id": pf.linked_entity_id,
                    "file_id": pf.file_id,
                    "filename": pf.filename,
                    "revision": pf.revision,
                    "pdm_state": pf.pdm_state,
                    "url": format!("/api/v2/tenants/{tenant}/files/{}", pf.file_id),
                }));
            }
        }
    }

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "part_id": row.linked_entity_id,
        "contains": contains,
        "where_used": where_used,
    }))
}

#[derive(Debug, Deserialize)]
struct UpsertDrawingBalloonBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    characteristic_id: Option<String>,
    #[serde(default)]
    balloon_no: Option<u32>,
    #[serde(default = "default_page_one")]
    page: u32,
    x_pct: f64,
    y_pct: f64,
    label: String,
}

fn default_page_one() -> u32 {
    1
}

async fn get_file_balloons(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let _ = load_tenant_file_row(&db, &company, &file_id)?;
    let balloons = db
        .list_drawing_balloons(&company, &file_id)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "balloons": balloons,
    }))
}

async fn post_file_balloon(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: UpsertDrawingBalloonBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let _ = load_tenant_file_row(&db, &company, &file_id)?;
    let label = req.label.trim();
    if label.is_empty() {
        return Err(ApiV2Err::validation("balloon label must not be empty"));
    }
    if !req.x_pct.is_finite()
        || !req.y_pct.is_finite()
        || !(0.0..=100.0).contains(&req.x_pct)
        || !(0.0..=100.0).contains(&req.y_pct)
    {
        return Err(ApiV2Err::validation(
            "x_pct and y_pct must be finite percentages between 0 and 100",
        ));
    }

    let existing = db
        .list_drawing_balloons(&company, &file_id)
        .map_err(map_erp_err_v2)?;
    let balloon_no = req
        .balloon_no
        .unwrap_or_else(|| existing.iter().map(|b| b.balloon_no).max().unwrap_or(0) + 1);
    let balloon_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("BLN-{}", Uuid::now_v7()));

    let row = DrawingBalloonRow {
        id: balloon_id,
        file_id: file_id.clone(),
        company: company.clone(),
        plan_id: req
            .plan_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        characteristic_id: req
            .characteristic_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        balloon_no,
        page: req.page.max(1),
        x_pct: req.x_pct,
        y_pct: req.y_pct,
        label: label.to_string(),
        created_at: Utc::now().to_rfc3339(),
    };

    db.upsert_drawing_balloon(&row).map_err(map_erp_err_v2)?;

    created_v2(json!({
        "balloon": row,
    }))
}

async fn delete_file_balloon(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id, balloon_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let _ = load_tenant_file_row(&db, &company, &file_id)?;
    let existing = db
        .list_drawing_balloons(&company, &file_id)
        .map_err(map_erp_err_v2)?;
    if !existing.iter().any(|b| b.id == balloon_id) {
        return Err(ApiV2Err::not_found(format!(
            "drawing balloon '{balloon_id}' not found on file '{file_id}'"
        )));
    }
    let deleted = db
        .delete_drawing_balloon(&balloon_id)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "deleted": deleted,
        "file_id": file_id,
        "balloon_id": balloon_id,
    }))
}

// ============================================================================
// 2D Drawing Redlining & Rev A vs Rev B Comparison
// ============================================================================

const DEFAULT_REDLINE_COLOR: &str = "#dc2626";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DrawingRedlineRecord {
    pub(crate) redline_id: String,
    pub(crate) file_id: String,
    pub(crate) company: String,
    pub(crate) kind: String,
    pub(crate) page: u32,
    pub(crate) x: f64,
    pub(crate) y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) points: Option<Vec<[f64; 2]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<String>,
    pub(crate) text: String,
    pub(crate) color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) eco_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) characteristic_no: Option<u32>,
    pub(crate) status: String,
    pub(crate) author_id: String,
    pub(crate) author_name: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resolved_by_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) resolution_note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DrawingRedlinesQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateDrawingRedlineBody {
    #[serde(default)]
    company: Option<String>,
    kind: String,
    #[serde(default = "default_page_one")]
    page: u32,
    x: f64,
    y: f64,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    points: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    label: Option<String>,
    text: String,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    characteristic_no: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct UpdateDrawingRedlineBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    points: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    #[serde(default)]
    characteristic_no: Option<u32>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    resolution_note: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CompareDrawingsQuery {
    #[serde(default)]
    company: Option<String>,
    before_file_id: String,
    after_file_id: String,
}

fn normalize_redline_kind(raw: &str) -> Result<String, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "callout" => Ok("callout".to_string()),
        "revision_cloud" => Ok("revision_cloud".to_string()),
        "note" => Ok("note".to_string()),
        "dimension_mark" => Ok("dimension_mark".to_string()),
        other => Err(ApiV2Err::validation(format!(
            "unsupported redline kind '{other}'; expected callout, revision_cloud, note, or dimension_mark"
        ))),
    }
}

fn normalize_redline_status(raw: &str) -> Result<String, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" => Ok("open".to_string()),
        "resolved" => Ok("resolved".to_string()),
        other => Err(ApiV2Err::validation(format!(
            "unsupported redline status '{other}'; expected open or resolved"
        ))),
    }
}

fn validate_normalized_coord(val: f64, field: &str) -> Result<(), ApiV2Err> {
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(ApiV2Err::validation(format!(
            "'{field}' must be a finite normalized coordinate between 0.0 and 1.0"
        )));
    }
    Ok(())
}

fn validate_redline_points(points: &[[f64; 2]]) -> Result<(), ApiV2Err> {
    for (idx, pt) in points.iter().enumerate() {
        if !pt[0].is_finite()
            || !pt[1].is_finite()
            || !(0.0..=1.0).contains(&pt[0])
            || !(0.0..=1.0).contains(&pt[1])
        {
            return Err(ApiV2Err::validation(format!(
                "points[{idx}] must contain finite normalized coordinates between 0.0 and 1.0"
            )));
        }
    }
    Ok(())
}

pub(crate) fn replay_file_redlines(
    state: &V2State,
    db: &TenantDb,
    company: &CompanyCode,
    file_id: &str,
) -> Result<Vec<DrawingRedlineRecord>, ApiV2Err> {
    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("file".to_string()),
            aggregate_id: Some(file_id.to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));

    let mut order: Vec<String> = Vec::new();
    let mut by_id: BTreeMap<String, DrawingRedlineRecord> = BTreeMap::new();

    for ev in events {
        match ev.event_type.as_str() {
            "drawing.redline_added" => {
                let raw_val = ev.payload.get("redline").unwrap_or(&ev.payload);
                if let Ok(mut rec) = serde_json::from_value::<DrawingRedlineRecord>(raw_val.clone())
                {
                    rec.author_name = resolve_actor_display_name(
                        state,
                        &rec.author_id,
                        Some(&rec.author_name),
                    );
                    if let Some(ref r_by) = rec.resolved_by {
                        rec.resolved_by_name = Some(resolve_actor_display_name(
                            state,
                            r_by,
                            rec.resolved_by_name.as_deref(),
                        ));
                    }
                    if !by_id.contains_key(&rec.redline_id) {
                        order.push(rec.redline_id.clone());
                    }
                    by_id.insert(rec.redline_id.clone(), rec);
                }
            }
            "drawing.redline_updated" => {
                let raw_val = ev.payload.get("redline").unwrap_or(&ev.payload);
                if let Ok(mut rec) = serde_json::from_value::<DrawingRedlineRecord>(raw_val.clone())
                {
                    if let Some(existing) = by_id.get(&rec.redline_id) {
                        rec.author_id = existing.author_id.clone();
                        rec.created_at = existing.created_at.clone();
                    } else {
                        order.push(rec.redline_id.clone());
                    }
                    rec.author_name = resolve_actor_display_name(
                        state,
                        &rec.author_id,
                        Some(&rec.author_name),
                    );
                    if let Some(ref r_by) = rec.resolved_by {
                        rec.resolved_by_name = Some(resolve_actor_display_name(
                            state,
                            r_by,
                            rec.resolved_by_name.as_deref(),
                        ));
                    }
                    by_id.insert(rec.redline_id.clone(), rec);
                }
            }
            "drawing.redline_deleted" => {
                if let Some(id) = ev.payload.get("redline_id").and_then(Value::as_str) {
                    by_id.remove(id);
                }
            }
            _ => {}
        }
    }

    let mut out = Vec::with_capacity(by_id.len());
    for id in order {
        if let Some(rec) = by_id.remove(&id) {
            out.push(rec);
        }
    }
    Ok(out)
}

async fn get_file_redlines(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<DrawingRedlinesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let file_row = load_tenant_file_row(&db, &company, &file_id)?;

    let status_filter = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(normalize_redline_status(raw)?),
        None => None,
    };
    let kind_filter = match query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(normalize_redline_kind(raw)?),
        None => None,
    };
    let eco_filter = query
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let all_redlines = replay_file_redlines(&state, &db, &company, &file_id)?;
    let filtered: Vec<DrawingRedlineRecord> = all_redlines
        .into_iter()
        .filter(|r| query.page.is_none_or(|p| r.page == p))
        .filter(|r| status_filter.as_deref().is_none_or(|st| r.status == st))
        .filter(|r| kind_filter.as_deref().is_none_or(|k| r.kind == k))
        .filter(|r| {
            eco_filter
                .as_deref()
                .is_none_or(|eid| r.eco_id.as_deref() == Some(eid))
        })
        .collect();

    let open_count = filtered.iter().filter(|r| r.status == "open").count();
    let resolved_count = filtered.iter().filter(|r| r.status == "resolved").count();

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": file_row.file_id,
        "filename": file_row.filename,
        "revision": file_row.revision,
        "total": filtered.len(),
        "open_count": open_count,
        "resolved_count": resolved_count,
        "redlines": filtered,
    }))
}

async fn post_file_redline(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company_hint = query
        .company
        .clone()
        .or_else(|| peek_company_from_body(&body));
    let mut company = resolve_company_code(&db, &principal, company_hint.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let req: CreateDrawingRedlineBody = parse_json_body(&body)?;
    if let Some(ref body_co) = req.company {
        company = resolve_company_code(&db, &principal, Some(body_co.as_str()))?;
        enforce_pdm_write(&principal, &company)?;
    }

    let _ = load_tenant_file_row(&db, &company, &file_id)?;

    let kind = normalize_redline_kind(&req.kind)?;
    if req.page == 0 {
        return Err(ApiV2Err::validation("page must be >= 1"));
    }
    validate_normalized_coord(req.x, "x")?;
    validate_normalized_coord(req.y, "y")?;
    if let Some(w) = req.width {
        validate_normalized_coord(w, "width")?;
    }
    if let Some(h) = req.height {
        validate_normalized_coord(h, "height")?;
    }
    if let Some(ref pts) = req.points {
        validate_redline_points(pts)?;
    }
    let text = req.text.trim();
    if text.is_empty() {
        return Err(ApiV2Err::validation("redline text must not be empty"));
    }
    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let color = req
        .color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_REDLINE_COLOR)
        .to_string();
    let eco_id = req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let now = Utc::now().to_rfc3339();
    let author_name =
        resolve_actor_display_name(&state, &principal.user_id, Some(&principal.display_name));
    let record = DrawingRedlineRecord {
        redline_id: format!("RDL-{}", Uuid::now_v7()),
        file_id: file_id.clone(),
        company: company.as_str().to_string(),
        kind,
        page: req.page,
        x: req.x,
        y: req.y,
        width: req.width,
        height: req.height,
        points: req.points,
        label,
        text: text.to_string(),
        color,
        eco_id,
        characteristic_no: req.characteristic_no,
        status: "open".to_string(),
        author_id: principal.user_id.clone(),
        author_name: author_name.clone(),
        created_at: now.clone(),
        updated_at: now,
        resolved_by: None,
        resolved_by_name: None,
        resolved_at: None,
        resolution_note: None,
    };

    let payload = serde_json::to_value(&record)
        .map_err(|e| ApiV2Err::internal(format!("serializing drawing redline: {e}")))?;
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &file_id,
        "drawing.redline_added",
        payload,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "drawing.redline_added",
            "company": company.as_str(),
            "file_id": file_id,
            "redline_id": record.redline_id,
            "eco_id": record.eco_id,
            "actor": principal.user_id,
            "actor_name": author_name,
        }),
    );

    created_v2(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "redline_id": record.redline_id,
        "redline": record,
    }))
}

async fn patch_file_redline(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id, redline_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company_hint = query
        .company
        .clone()
        .or_else(|| peek_company_from_body(&body));
    let mut company = resolve_company_code(&db, &principal, company_hint.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let req: UpdateDrawingRedlineBody = parse_json_body(&body)?;
    if let Some(ref body_co) = req.company {
        company = resolve_company_code(&db, &principal, Some(body_co.as_str()))?;
        enforce_pdm_write(&principal, &company)?;
    }

    let _ = load_tenant_file_row(&db, &company, &file_id)?;

    let mut current = replay_file_redlines(&state, &db, &company, &file_id)?
        .into_iter()
        .find(|r| r.redline_id == redline_id)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "drawing redline '{redline_id}' not found on file '{file_id}'"
            ))
        })?;

    if let Some(ref raw_kind) = req.kind {
        current.kind = normalize_redline_kind(raw_kind)?;
    }
    if let Some(page) = req.page {
        if page == 0 {
            return Err(ApiV2Err::validation("page must be >= 1"));
        }
        current.page = page;
    }
    if let Some(x) = req.x {
        validate_normalized_coord(x, "x")?;
        current.x = x;
    }
    if let Some(y) = req.y {
        validate_normalized_coord(y, "y")?;
        current.y = y;
    }
    if let Some(w) = req.width {
        validate_normalized_coord(w, "width")?;
        current.width = Some(w);
    }
    if let Some(h) = req.height {
        validate_normalized_coord(h, "height")?;
        current.height = Some(h);
    }
    if let Some(ref pts) = req.points {
        validate_redline_points(pts)?;
        current.points = Some(pts.clone());
    }
    if let Some(ref raw_text) = req.text {
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            return Err(ApiV2Err::validation("redline text must not be empty"));
        }
        current.text = trimmed.to_string();
    }
    if let Some(ref raw_label) = req.label {
        let trimmed = raw_label.trim();
        current.label = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ref raw_color) = req.color {
        let trimmed = raw_color.trim();
        if trimmed.is_empty() {
            return Err(ApiV2Err::validation("redline color must not be empty"));
        }
        current.color = trimmed.to_string();
    }
    if let Some(ref raw_eco) = req.eco_id {
        let trimmed = raw_eco.trim();
        current.eco_id = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ch_no) = req.characteristic_no {
        current.characteristic_no = Some(ch_no);
    }

    let now = Utc::now().to_rfc3339();
    let actor_name =
        resolve_actor_display_name(&state, &principal.user_id, Some(&principal.display_name));

    if let Some(ref raw_status) = req.status {
        let next_status = normalize_redline_status(raw_status)?;
        current.status = next_status.clone();
        if next_status == "resolved" {
            current.resolved_by = Some(principal.user_id.clone());
            current.resolved_by_name = Some(actor_name.clone());
            current.resolved_at = Some(now.clone());
            if let Some(ref note) = req.resolution_note {
                let trimmed = note.trim();
                current.resolution_note = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
        } else {
            current.resolved_by = None;
            current.resolved_by_name = None;
            current.resolved_at = None;
            current.resolution_note = None;
        }
    } else if let Some(ref note) = req.resolution_note {
        let trimmed = note.trim();
        current.resolution_note = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }

    current.updated_at = now.clone();

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &file_id,
        "drawing.redline_updated",
        json!({
            "redline_id": current.redline_id,
            "file_id": file_id,
            "redline": current,
            "updated_by": principal.user_id,
            "updated_by_name": actor_name,
            "updated_at": now,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "drawing.redline_updated",
            "company": company.as_str(),
            "file_id": file_id,
            "redline_id": current.redline_id,
            "status": current.status,
            "actor": principal.user_id,
            "actor_name": actor_name,
        }),
    );

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": file_id,
        "redline_id": current.redline_id,
        "redline": current,
    }))
}

async fn delete_file_redline(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id, redline_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_pdm_write(&principal, &company)?;

    let _ = load_tenant_file_row(&db, &company, &file_id)?;

    let existing = replay_file_redlines(&state, &db, &company, &file_id)?;
    if !existing.iter().any(|r| r.redline_id == redline_id) {
        return Err(ApiV2Err::not_found(format!(
            "drawing redline '{redline_id}' not found on file '{file_id}'"
        )));
    }

    let now = Utc::now().to_rfc3339();
    let actor_name =
        resolve_actor_display_name(&state, &principal.user_id, Some(&principal.display_name));
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "file",
        &file_id,
        "drawing.redline_deleted",
        json!({
            "redline_id": redline_id,
            "file_id": file_id,
            "deleted_by": principal.user_id,
            "deleted_by_name": actor_name,
            "deleted_at": now,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "drawing.redline_deleted",
            "company": company.as_str(),
            "file_id": file_id,
            "redline_id": redline_id,
            "actor": principal.user_id,
            "actor_name": actor_name,
        }),
    );

    ok_v2(json!({
        "deleted": true,
        "company": company.as_str(),
        "file_id": file_id,
        "redline_id": redline_id,
    }))
}

fn drawing_compare_file_meta(row: &TenantFileRow, tenant: &str) -> Value {
    let part_id = row
        .linked_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    json!({
        "file_id": row.file_id,
        "filename": row.filename,
        "revision": row.revision,
        "sha256": row.sha256,
        "byte_size": row.size_bytes,
        "mime_type": row.mime_type,
        "pdm_state": row.pdm_state,
        "part_id": part_id,
        "content_url": format!("/api/v2/tenants/{tenant}/files/{}", row.file_id),
    })
}

fn format_revision_label(rev: Option<&str>, fallback: &str) -> String {
    match rev.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) => {
            if r.to_ascii_lowercase().starts_with("rev ") {
                r.to_string()
            } else {
                format!("Rev {r}")
            }
        }
        None => fallback.to_string(),
    }
}

async fn get_cad_drawings_compare(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompareDrawingsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let before_id = query.before_file_id.trim();
    let after_id = query.after_file_id.trim();
    if before_id.is_empty() || after_id.is_empty() {
        return Err(ApiV2Err::validation(
            "before_file_id and after_file_id query parameters are required",
        ));
    }

    let before_row = load_tenant_file_row(&db, &company, before_id)?;
    let after_row = load_tenant_file_row(&db, &company, after_id)?;

    let content_changed = before_row.sha256 != after_row.sha256;

    let before_balloons = db
        .list_drawing_balloons(&company, &before_row.file_id)
        .map_err(map_erp_err_v2)?;
    let after_balloons = db
        .list_drawing_balloons(&company, &after_row.file_id)
        .map_err(map_erp_err_v2)?;

    let before_by_no: BTreeMap<u32, &DrawingBalloonRow> =
        before_balloons.iter().map(|b| (b.balloon_no, b)).collect();
    let after_by_no: BTreeMap<u32, &DrawingBalloonRow> =
        after_balloons.iter().map(|b| (b.balloon_no, b)).collect();

    let mut added: Vec<DrawingBalloonRow> = Vec::new();
    let mut removed: Vec<DrawingBalloonRow> = Vec::new();
    let mut changed: Vec<Value> = Vec::new();
    let mut unchanged_count: usize = 0;

    for (&no, &after_b) in &after_by_no {
        if let Some(&before_b) = before_by_no.get(&no) {
            let mut changed_fields: Vec<&'static str> = Vec::new();
            if before_b.label.trim() != after_b.label.trim() {
                changed_fields.push("label");
            }
            if before_b.characteristic_id != after_b.characteristic_id {
                changed_fields.push("characteristic_id");
            }
            if before_b.plan_id != after_b.plan_id {
                changed_fields.push("plan_id");
            }
            if before_b.page != after_b.page {
                changed_fields.push("page");
            }
            if (before_b.x_pct - after_b.x_pct).abs() > 0.01 {
                changed_fields.push("x_pct");
            }
            if (before_b.y_pct - after_b.y_pct).abs() > 0.01 {
                changed_fields.push("y_pct");
            }
            if changed_fields.is_empty() {
                unchanged_count += 1;
            } else {
                changed.push(json!({
                    "balloon_no": no,
                    "before": before_b,
                    "after": after_b,
                    "changed_fields": changed_fields,
                }));
            }
        } else {
            added.push(after_b.clone());
        }
    }
    for (&no, &before_b) in &before_by_no {
        if !after_by_no.contains_key(&no) {
            removed.push(before_b.clone());
        }
    }

    let before_redlines = replay_file_redlines(&state, &db, &company, &before_row.file_id)?;
    let after_redlines = replay_file_redlines(&state, &db, &company, &after_row.file_id)?;
    let open_before_count = before_redlines
        .iter()
        .filter(|r| r.status == "open")
        .count();
    let open_after_count = after_redlines.iter().filter(|r| r.status == "open").count();
    let resolved_after_count = after_redlines
        .iter()
        .filter(|r| r.status == "resolved")
        .count();

    let mut linked_eco_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ref eid) = before_row.eco_id
        && !eid.trim().is_empty()
    {
        linked_eco_ids.insert(eid.trim().to_string());
    }
    if let Some(ref eid) = after_row.eco_id
        && !eid.trim().is_empty()
    {
        linked_eco_ids.insert(eid.trim().to_string());
    }
    for r in before_redlines.iter().chain(after_redlines.iter()) {
        if let Some(ref eid) = r.eco_id
            && !eid.trim().is_empty()
        {
            linked_eco_ids.insert(eid.trim().to_string());
        }
    }
    for eco in load_company_ecos(&db, &company)? {
        let matches_file = eco.before_file_id.as_deref() == Some(before_row.file_id.as_str())
            || eco.after_file_id.as_deref() == Some(before_row.file_id.as_str())
            || eco.before_file_id.as_deref() == Some(after_row.file_id.as_str())
            || eco.after_file_id.as_deref() == Some(after_row.file_id.as_str());
        if matches_file {
            linked_eco_ids.insert(eco.eco_id);
        }
    }

    let rev_before = format_revision_label(before_row.revision.as_deref(), "Before");
    let rev_after = format_revision_label(after_row.revision.as_deref(), "After");
    let mut summary_parts: Vec<String> = Vec::new();
    if !content_changed {
        summary_parts.push("file content unchanged".to_string());
    }
    if !changed.is_empty() {
        let noun = if changed.len() == 1 {
            "balloon dimension"
        } else {
            "balloon dimensions"
        };
        summary_parts.push(format!("{} {noun} changed", changed.len()));
    }
    if !added.is_empty() {
        let suffix = if changed.is_empty() {
            if added.len() == 1 {
                "balloon added"
            } else {
                "balloons added"
            }
        } else {
            "added"
        };
        summary_parts.push(format!("{} {suffix}", added.len()));
    }
    if !removed.is_empty() {
        let suffix = if changed.is_empty() && added.is_empty() {
            if removed.len() == 1 {
                "balloon removed"
            } else {
                "balloons removed"
            }
        } else {
            "removed"
        };
        summary_parts.push(format!("{} {suffix}", removed.len()));
    }
    if open_after_count > 0 {
        let noun = if open_after_count == 1 {
            "open redline"
        } else {
            "open redlines"
        };
        summary_parts.push(format!("{open_after_count} {noun}"));
    }
    if summary_parts.is_empty() {
        summary_parts.push(if content_changed {
            "drawing content updated with no balloon or redline changes".to_string()
        } else {
            "no drawing differences detected".to_string()
        });
    }
    let summary = format!("{rev_before} -> {rev_after}: {}", summary_parts.join(", "));

    ok_v2(json!({
        "company": company.as_str(),
        "before": drawing_compare_file_meta(&before_row, &tenant),
        "after": drawing_compare_file_meta(&after_row, &tenant),
        "content_changed": content_changed,
        "balloon_diff": {
            "added": added,
            "removed": removed,
            "changed": changed,
            "unchanged_count": unchanged_count,
        },
        "redlines": {
            "before": before_redlines,
            "after": after_redlines,
            "open_before_count": open_before_count,
            "open_after_count": open_after_count,
            "resolved_after_count": resolved_after_count,
        },
        "linked_eco_ids": linked_eco_ids.into_iter().collect::<Vec<_>>(),
        "summary": summary,
    }))
}

async fn get_tenant_file_download(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let (meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, &file_id)?;

    let mut resp_headers = HeaderMap::new();
    let content_type = HeaderValue::from_str(&meta.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    resp_headers.insert(header::CONTENT_TYPE, content_type);
    if let Ok(cd) = HeaderValue::from_str(&format!("inline; filename=\"{}\"", meta.filename)) {
        resp_headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    if let Ok(sha) = HeaderValue::from_str(&meta.sha256) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha);
    }

    Ok((StatusCode::OK, resp_headers, bytes).into_response())
}

// ============================================================================
// 6. 3D Model Serving (C15: `.mesh` binary payload for `<bomcad-viewer src=...>`)
// ============================================================================

async fn get_cad_model_mesh(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, file_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let (meta, raw_bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, &file_id)?;
    let mesh_bytes = if meta.filename.to_ascii_lowercase().ends_with(".mesh") {
        raw_bytes
    } else {
        let scene = load_scene_from_bytes(&raw_bytes, &meta.filename)?;
        bomcad_io::write_payload(&scene)
            .map_err(|e| ApiV2Err::internal(format!("serializing .mesh payload failed: {e}")))?
    };

    let sha = format!("{:x}", Sha256::digest(&mesh_bytes));
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    if let Ok(sha_val) = HeaderValue::from_str(&sha) {
        resp_headers.insert(HeaderName::from_static("x-bomcad-sha256"), sha_val);
    }

    Ok((StatusCode::OK, resp_headers, mesh_bytes).into_response())
}

// ============================================================================
// 7. POST /cad/fit (Real `bomcad-fit` Clearance & Interference Check)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SceneOrPath {
    Inline(InlineSceneInput),
    Path(String),
}

#[derive(Debug, Deserialize)]
struct CadFitBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    cad_path: Option<String>,
    part_a: String,
    part_b: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    min_clearance_mm: Option<f64>,
    #[serde(default)]
    max_clearance_mm: Option<f64>,
    #[serde(default)]
    pull: Option<[f64; 3]>,
    #[serde(default)]
    travel_mm: Option<f64>,
}

fn match_solids_flex(prepared: &Prepared, selector: &str) -> Vec<usize> {
    let direct = prepared.matches(selector);
    if !direct.is_empty() {
        return direct;
    }
    let needle = selector.trim().to_ascii_lowercase();
    prepared
        .names()
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_ascii_lowercase().contains(&needle))
        .map(|(idx, _)| idx)
        .collect()
}

async fn post_cad_fit(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadFitBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.file_id.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;

    let prepared = Prepared::new(Arc::new(scene));
    let a_ids = match_solids_flex(&prepared, &req.part_a);
    let b_ids = match_solids_flex(&prepared, &req.part_b);
    if a_ids.is_empty() {
        return Err(ApiV2Err::validation(format!(
            "part_a '{}' matched zero solids in scene (available: {:?})",
            req.part_a,
            prepared.names()
        )));
    }
    if b_ids.is_empty() {
        return Err(ApiV2Err::validation(format!(
            "part_b '{}' matched zero solids in scene (available: {:?})",
            req.part_b,
            prepared.names()
        )));
    }

    let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => FitKind::parse(k).ok_or_else(|| {
            ApiV2Err::validation(format!(
                "invalid fit kind '{k}'; expected fixed, sliding, press, or clear"
            ))
        })?,
        None => FitKind::Clear,
    };
    let gap = match (req.min_clearance_mm, req.max_clearance_mm) {
        (Some(lo), Some(hi)) => Some([lo, hi]),
        (Some(lo), None) => Some([lo, f64::INFINITY]),
        (None, Some(hi)) => Some([kind.gap()[0], hi]),
        (None, None) => None,
    };
    let meant = FitMeant {
        kind,
        gap,
        pull: req.pull,
        travel: req.travel_mm,
    };

    let around: Vec<usize> = (0..prepared.names().len())
        .filter(|i| !a_ids.contains(i) && !b_ids.contains(i))
        .collect();
    let report = bomcad_fit::measure(
        &prepared,
        &a_ids,
        &b_ids,
        &around,
        &meant,
        &FitOptions::default(),
    )
    .map_err(|e| ApiV2Err::validation(format!("fit clearance check failed: {e}")))?;

    let least_clearance_mm = report.least.as_ref().map(|l| l.mm);
    let passed = report.state == FitState::Fits;
    let summary = report.summary_of(&req.part_a, &req.part_b);
    let reasons = report.reasons_of(&req.part_a, &req.part_b);

    ok_v2(json!({
        "company": company.as_str(),
        "part_a": req.part_a,
        "part_b": req.part_b,
        "state": report.state,
        "passed": passed,
        "least_clearance_mm": least_clearance_mm,
        "interference_mm3": report.interference_mm3,
        "summary": summary,
        "reasons": reasons,
        "report": report,
    }))
}

// ============================================================================
// 7B. All-Pairs `overlap * *` Clash Scan & Persisted CAD Fit Rules / Runs
// ============================================================================

fn aabb_distance_mm(a: [[f64; 3]; 2], b: [[f64; 3]; 2]) -> f64 {
    (0..3)
        .map(|k| (b[0][k] - a[1][k]).max(a[0][k] - b[1][k]).max(0.0).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[derive(Debug, Deserialize)]
struct CadClashScanBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    cad_path: Option<String>,
    #[serde(default)]
    clearance_threshold_mm: Option<f64>,
}

async fn post_cad_clash_scan(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadClashScanBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let file_id_str = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let file_linked_part = file_id_str
        .as_deref()
        .and_then(|fid| load_tenant_file_row(&db, &company, fid).ok())
        .and_then(|f| f.linked_entity_id);

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        file_id_str.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;

    let prepared = Prepared::new(Arc::new(scene));
    let names = prepared.names();
    let solid_count = names.len();
    let threshold_mm = req
        .clearance_threshold_mm
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);

    let mut pairs_checked: usize = 0;
    let mut clash_count: usize = 0;
    let mut tight_count: usize = 0;
    let mut min_clearance_mm: Option<f64> = None;
    let mut pairs_out: Vec<Value> = Vec::new();

    for i in 0..solid_count {
        for j in (i + 1)..solid_count {
            pairs_checked += 1;
            let box_dist = match (prepared.bounds(i), prepared.bounds(j)) {
                (Some(ba), Some(bb)) => aabb_distance_mm(ba, bb),
                _ => 0.0,
            };

            let measure_exact = box_dist <= threshold_mm.max(0.001) || solid_count <= 25;
            if !measure_exact {
                min_clearance_mm = Some(match min_clearance_mm {
                    Some(cur) => cur.min(box_dist),
                    None => box_dist,
                });
                continue;
            }

            let (mesh_a, mesh_b) = match (prepared.mesh(i), prepared.mesh(j)) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => {
                    pairs_out.push(json!({
                        "solid_a": names[i],
                        "solid_b": names[j],
                        "status": "unknown",
                        "clash": false,
                        "clearance_mm": null,
                        "intersection_volume_mm3": null,
                        "error": format!("{e:#}"),
                    }));
                    continue;
                }
            };

            match cad_geometry::gap(&mesh_a, &mesh_b, [0.0; 3]) {
                Ok(gap) => {
                    let overlap_vol = gap.intersection_volume_mm3.unwrap_or(0.0);
                    let is_clash = overlap_vol > cad_geometry::CONTACT_RESIDUE_MM3;
                    let clearance = gap.clearance_mm.unwrap_or(gap.surface_distance_mm);
                    let is_tight = !is_clash && threshold_mm > 0.0 && clearance < threshold_mm;

                    if is_clash {
                        clash_count += 1;
                    } else if is_tight {
                        tight_count += 1;
                    }
                    min_clearance_mm = Some(match min_clearance_mm {
                        Some(cur) => cur.min(clearance),
                        None => clearance,
                    });

                    let status = if is_clash {
                        "clash"
                    } else if is_tight {
                        "tight"
                    } else {
                        "clear"
                    };

                    pairs_out.push(json!({
                        "solid_a": names[i],
                        "solid_b": names[j],
                        "status": status,
                        "clash": is_clash,
                        "clearance_mm": (clearance * 10000.0).round() / 10000.0,
                        "surface_distance_mm": (gap.surface_distance_mm * 10000.0).round() / 10000.0,
                        "intersection_volume_mm3": (overlap_vol * 10000.0).round() / 10000.0,
                        "point_a": gap.point_a,
                        "point_b": gap.point_b,
                        "volume_error": gap.volume_error,
                    }));
                }
                Err(e) => {
                    pairs_out.push(json!({
                        "solid_a": names[i],
                        "solid_b": names[j],
                        "status": "unknown",
                        "clash": false,
                        "clearance_mm": null,
                        "intersection_volume_mm3": null,
                        "error": format!("{e:#}"),
                    }));
                }
            }
        }
    }

    pairs_out.sort_by(|a, b| {
        let a_clash = a["clash"].as_bool().unwrap_or(false);
        let b_clash = b["clash"].as_bool().unwrap_or(false);
        b_clash
            .cmp(&a_clash)
            .then_with(|| {
                let av = a["intersection_volume_mm3"].as_f64().unwrap_or(0.0);
                let bv = b["intersection_volume_mm3"].as_f64().unwrap_or(0.0);
                bv.total_cmp(&av)
            })
            .then_with(|| {
                let ac = a["clearance_mm"].as_f64().unwrap_or(f64::INFINITY);
                let bc = b["clearance_mm"].as_f64().unwrap_or(f64::INFINITY);
                ac.total_cmp(&bc)
            })
    });

    let verdict = if clash_count > 0 {
        "fail"
    } else if tight_count > 0 {
        "warn"
    } else {
        "pass"
    };
    let passed = clash_count == 0 && tight_count == 0;
    let rounded_min = min_clearance_mm.map(|v| (v * 10000.0).round() / 10000.0);

    let part_id = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(file_linked_part)
        .or_else(|| names.first().cloned())
        .unwrap_or_else(|| "ASSEMBLY".to_string());

    let seq = db
        .next_sequence(&format!("FITRUN-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let run_id = format!("FITRUN-{seq:06}");
    let results_payload = json!({
        "kind": "clash_scan",
        "solid_count": solid_count,
        "pairs_checked": pairs_checked,
        "clash_count": clash_count,
        "tight_count": tight_count,
        "clearance_threshold_mm": threshold_mm,
        "min_clearance_mm": rounded_min,
        "pairs": pairs_out,
    });
    let run_row = CadFitRunRow {
        run_id: run_id.clone(),
        company: company.clone(),
        file_id: file_id_str.clone().unwrap_or_else(|| "inline".to_string()),
        part_id: part_id.clone(),
        verdict: verdict.to_string(),
        results_json: serde_json::to_string(&results_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing clash scan run: {e}")))?,
        created_at: Utc::now().to_rfc3339(),
        actor_id: principal.user_id.clone(),
    };
    db.insert_cad_fit_run(&run_row).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "cad.clash_scan_completed",
            "company": company.as_str(),
            "run_id": run_id,
            "file_id": run_row.file_id,
            "part_id": part_id,
            "clash_count": clash_count,
            "verdict": verdict,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "run_id": run_id,
        "company": company.as_str(),
        "file_id": run_row.file_id,
        "part_id": part_id,
        "solid_count": solid_count,
        "pairs_checked": pairs_checked,
        "clash_count": clash_count,
        "tight_count": tight_count,
        "clearance_threshold_mm": threshold_mm,
        "min_clearance_mm": rounded_min,
        "verdict": verdict,
        "passed": passed,
        "pairs": pairs_out,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ListFitRulesQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpsertFitRuleBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    rule_id: Option<String>,
    part_id: String,
    name: String,
    solid_a: String,
    solid_b: String,
    min_clearance_mm: f64,
    #[serde(default)]
    max_clearance_mm: Option<f64>,
    #[serde(default)]
    gate_eco: bool,
}

async fn get_cad_fit_rules(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListFitRulesQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let rules = db
        .list_cad_fit_rules(&company, query.part_id.as_deref())
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": company.as_str(),
        "rules": rules,
    }))
}

async fn post_cad_fit_rule(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: UpsertFitRuleBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let part_id = req.part_id.trim();
    let name = req.name.trim();
    let solid_a = req.solid_a.trim();
    let solid_b = req.solid_b.trim();
    if part_id.is_empty() || name.is_empty() || solid_a.is_empty() || solid_b.is_empty() {
        return Err(ApiV2Err::validation(
            "part_id, name, solid_a, and solid_b must not be empty",
        ));
    }
    if !req.min_clearance_mm.is_finite() {
        return Err(ApiV2Err::validation("min_clearance_mm must be finite"));
    }
    if let Some(max_c) = req.max_clearance_mm {
        if !max_c.is_finite() || max_c < req.min_clearance_mm {
            return Err(ApiV2Err::validation(
                "max_clearance_mm must be finite and >= min_clearance_mm",
            ));
        }
    }

    let rule_id = match req
        .rule_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("FITRULE-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("FITRULE-{seq:05}")
        }
    };

    let row = CadFitRuleRow {
        rule_id,
        company: company.clone(),
        part_id: part_id.to_string(),
        name: name.to_string(),
        solid_a: solid_a.to_string(),
        solid_b: solid_b.to_string(),
        min_clearance_mm: req.min_clearance_mm,
        max_clearance_mm: req.max_clearance_mm,
        gate_eco: req.gate_eco,
        created_at: Utc::now().to_rfc3339(),
    };
    db.upsert_cad_fit_rule(&row).map_err(map_erp_err_v2)?;

    created_v2(json!({
        "rule": row,
    }))
}

async fn delete_cad_fit_rule(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, rule_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let rules = db
        .list_cad_fit_rules(&company, None)
        .map_err(map_erp_err_v2)?;
    if !rules.iter().any(|r| r.rule_id == rule_id) {
        return Err(ApiV2Err::not_found(format!(
            "CAD fit rule '{rule_id}' not found"
        )));
    }
    let deleted = db.delete_cad_fit_rule(&rule_id).map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "deleted": deleted,
        "rule_id": rule_id,
    }))
}

#[derive(Debug, Deserialize)]
struct RunFitRulesBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    rule_ids: Vec<String>,
    #[serde(default)]
    scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    cad_path: Option<String>,
}

async fn post_cad_fit_rules_run(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RunFitRulesBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let file_id_str = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let part_filter = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut rules = db
        .list_cad_fit_rules(&company, part_filter)
        .map_err(map_erp_err_v2)?;
    if !req.rule_ids.is_empty() {
        let wanted: BTreeSet<&str> = req.rule_ids.iter().map(String::as_str).collect();
        rules.retain(|r| wanted.contains(r.rule_id.as_str()));
    }
    if rules.is_empty() {
        return Err(ApiV2Err::validation(
            "no CAD fit rules found matching the requested part_id / rule_ids",
        ));
    }

    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        file_id_str.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;
    let prepared = Prepared::new(Arc::new(scene));

    let mut results = Vec::with_capacity(rules.len());
    let mut passed_count: usize = 0;
    let mut failed_count: usize = 0;

    for rule in &rules {
        let a_ids = match_solids_flex(&prepared, &rule.solid_a);
        let b_ids = match_solids_flex(&prepared, &rule.solid_b);
        if a_ids.is_empty() || b_ids.is_empty() {
            failed_count += 1;
            results.push(json!({
                "rule_id": rule.rule_id,
                "name": rule.name,
                "solid_a": rule.solid_a,
                "solid_b": rule.solid_b,
                "min_clearance_mm": rule.min_clearance_mm,
                "max_clearance_mm": rule.max_clearance_mm,
                "gate_eco": rule.gate_eco,
                "state": "unmeasured",
                "passed": false,
                "least_clearance_mm": null,
                "interference_mm3": null,
                "error": format!(
                    "solid selector matched {} solids for '{}' and {} solids for '{}'",
                    a_ids.len(), rule.solid_a, b_ids.len(), rule.solid_b
                ),
            }));
            continue;
        }

        let hi = rule.max_clearance_mm.unwrap_or(f64::INFINITY);
        let meant = FitMeant {
            kind: FitKind::Clear,
            gap: Some([rule.min_clearance_mm, hi]),
            pull: None,
            travel: None,
        };
        let around: Vec<usize> = (0..prepared.names().len())
            .filter(|i| !a_ids.contains(i) && !b_ids.contains(i))
            .collect();

        match bomcad_fit::measure(
            &prepared,
            &a_ids,
            &b_ids,
            &around,
            &meant,
            &FitOptions::default(),
        ) {
            Ok(report) => {
                let passed = report.state == FitState::Fits;
                if passed {
                    passed_count += 1;
                } else {
                    failed_count += 1;
                }
                results.push(json!({
                    "rule_id": rule.rule_id,
                    "name": rule.name,
                    "solid_a": rule.solid_a,
                    "solid_b": rule.solid_b,
                    "min_clearance_mm": rule.min_clearance_mm,
                    "max_clearance_mm": rule.max_clearance_mm,
                    "gate_eco": rule.gate_eco,
                    "state": report.state,
                    "passed": passed,
                    "least_clearance_mm": report.least.as_ref().map(|l| l.mm),
                    "interference_mm3": report.interference_mm3,
                    "summary": report.summary_of(&rule.solid_a, &rule.solid_b),
                    "reasons": report.reasons_of(&rule.solid_a, &rule.solid_b),
                }));
            }
            Err(e) => {
                failed_count += 1;
                results.push(json!({
                    "rule_id": rule.rule_id,
                    "name": rule.name,
                    "solid_a": rule.solid_a,
                    "solid_b": rule.solid_b,
                    "min_clearance_mm": rule.min_clearance_mm,
                    "max_clearance_mm": rule.max_clearance_mm,
                    "gate_eco": rule.gate_eco,
                    "state": "unmeasured",
                    "passed": false,
                    "error": format!("{e:#}"),
                }));
            }
        }
    }

    let passed = failed_count == 0;
    let verdict = if passed { "pass" } else { "fail" };
    let resolved_part_id = part_filter
        .map(ToOwned::to_owned)
        .or_else(|| rules.first().map(|r| r.part_id.clone()))
        .unwrap_or_else(|| "ASSEMBLY".to_string());

    let seq = db
        .next_sequence(&format!("FITRUN-{}", company.as_str()))
        .map_err(map_erp_err_v2)?;
    let run_id = format!("FITRUN-{seq:06}");
    let run_payload = json!({
        "kind": "fit_rules_run",
        "rules_evaluated": rules.len(),
        "passed_count": passed_count,
        "failed_count": failed_count,
        "results": results,
    });
    let run_row = CadFitRunRow {
        run_id: run_id.clone(),
        company: company.clone(),
        file_id: file_id_str.unwrap_or_else(|| "inline".to_string()),
        part_id: resolved_part_id.clone(),
        verdict: verdict.to_string(),
        results_json: serde_json::to_string(&run_payload)
            .map_err(|e| ApiV2Err::internal(format!("serializing fit rules run: {e}")))?,
        created_at: Utc::now().to_rfc3339(),
        actor_id: principal.user_id.clone(),
    };
    db.insert_cad_fit_run(&run_row).map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "run_id": run_id,
        "company": company.as_str(),
        "file_id": run_row.file_id,
        "part_id": resolved_part_id,
        "verdict": verdict,
        "passed": passed,
        "rules_evaluated": rules.len(),
        "passed_count": passed_count,
        "failed_count": failed_count,
        "results": results,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ListFitRunsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
}

async fn get_cad_fit_runs(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListFitRunsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let rows = db
        .list_cad_fit_runs(&company, query.part_id.as_deref(), query.file_id.as_deref())
        .map_err(map_erp_err_v2)?;
    let runs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let parsed: Value = serde_json::from_str(&r.results_json).unwrap_or(Value::Null);
            json!({
                "run_id": r.run_id,
                "company": r.company.as_str(),
                "file_id": r.file_id,
                "part_id": r.part_id,
                "verdict": r.verdict,
                "results": parsed,
                "created_at": r.created_at,
                "actor_id": r.actor_id,
            })
        })
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "runs": runs,
    }))
}

// ============================================================================
// 8. POST /cad/print (FFF 3D-Print Filament, Time & Cost Estimator)
// ============================================================================

#[derive(Debug, Deserialize)]
struct CadPrintBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    scene: Option<SceneOrPath>,
    #[serde(default, alias = "path")]
    cad_path: Option<String>,
    #[serde(default)]
    gcode: Option<String>,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    nozzle_mm: Option<f64>,
    #[serde(default)]
    layer_height_mm: Option<f64>,
    #[serde(default)]
    infill_pct: Option<f64>,
    #[serde(default, alias = "filament_usd_per_kg", alias = "cost_per_kg")]
    filament_cost_per_kg: Option<f64>,
    #[serde(default, alias = "machine_cost_per_hr", alias = "machine_rate_hr")]
    machine_rate_per_hr: Option<f64>,
    #[serde(default, alias = "batch_size", alias = "bed_qty")]
    parts_per_bed: Option<u32>,
}

/// Sensible desktop FFF machine operating rate (power + wear amortization) when caller omits
/// `machine_rate_per_hr`.
const DEFAULT_FFF_MACHINE_RATE_PER_HR: f64 = 2.50;

struct PrintCostBreakdown {
    filament_grams: f64,
    print_time_minutes: f64,
    print_time_hours: f64,
    parts_per_bed: u32,
    bed_total_minutes: f64,
    filament_cost_per_kg: f64,
    machine_rate_per_hr: f64,
    material_cost_cents: i64,
    machine_cost_cents: i64,
    estimated_unit_cost_cents: i64,
}

fn format_usd_cents(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn compute_print_cost_breakdown(
    raw_filament_grams: f64,
    raw_print_time_secs: f64,
    raw_cost_per_kg: f64,
    raw_machine_rate_hr: f64,
    raw_parts_per_bed: u32,
) -> PrintCostBreakdown {
    let safe_grams = if raw_filament_grams.is_finite() {
        raw_filament_grams.max(0.0)
    } else {
        0.0
    };
    let safe_secs = if raw_print_time_secs.is_finite() {
        raw_print_time_secs.max(0.0)
    } else {
        0.0
    };
    let filament_grams = (safe_grams * 100.0).round() / 100.0;
    let print_time_minutes = ((safe_secs / 60.0) * 10.0).round() / 10.0;
    let print_time_hours = ((print_time_minutes / 60.0) * 100.0).round() / 100.0;
    let parts_per_bed = raw_parts_per_bed.clamp(1, 500);
    let bed_total_minutes = if parts_per_bed <= 1 {
        print_time_minutes
    } else {
        ((print_time_minutes * (parts_per_bed as f64) * 0.94) * 10.0).round() / 10.0
    };

    let filament_cost_per_kg = (raw_cost_per_kg.max(0.0) * 100.0).round() / 100.0;
    let machine_rate_per_hr = (raw_machine_rate_hr.max(0.0) * 100.0).round() / 100.0;

    let material_cost_cents =
        ((filament_grams / 1000.0) * filament_cost_per_kg * 100.0).round() as i64;
    let machine_cost_cents =
        ((print_time_minutes / 60.0) * machine_rate_per_hr * 100.0).round() as i64;
    let estimated_unit_cost_cents = material_cost_cents + machine_cost_cents;

    PrintCostBreakdown {
        filament_grams,
        print_time_minutes,
        print_time_hours,
        parts_per_bed,
        bed_total_minutes,
        filament_cost_per_kg,
        machine_rate_per_hr,
        material_cost_cents,
        machine_cost_cents,
        estimated_unit_cost_cents,
    }
}

struct FilamentSpec {
    material: &'static str,
    density_g_cm3: f64,
    default_cost_per_kg: f64,
    default_print_speed_mm_s: f64,
    bed_temp_c: u16,
    nozzle_temp_c: u16,
}

fn filament_spec_for(raw: Option<&str>) -> FilamentSpec {
    match raw
        .map(str::trim)
        .unwrap_or("PETG")
        .to_ascii_uppercase()
        .as_str()
    {
        "ASA" => FilamentSpec {
            material: "ASA",
            density_g_cm3: 1.07,
            default_cost_per_kg: 34.0,
            default_print_speed_mm_s: 120.0,
            bed_temp_c: 100,
            nozzle_temp_c: 260,
        },
        "PLA" | "PLA+" => FilamentSpec {
            material: "PLA",
            density_g_cm3: 1.24,
            default_cost_per_kg: 24.0,
            default_print_speed_mm_s: 160.0,
            bed_temp_c: 60,
            nozzle_temp_c: 215,
        },
        "PA12-CF" | "PA12CF" | "PA-CF" | "NYLON-CF" => FilamentSpec {
            material: "PA12-CF",
            density_g_cm3: 1.18,
            default_cost_per_kg: 95.0,
            default_print_speed_mm_s: 80.0,
            bed_temp_c: 100,
            nozzle_temp_c: 290,
        },
        "ABS" => FilamentSpec {
            material: "ABS",
            density_g_cm3: 1.04,
            default_cost_per_kg: 28.0,
            default_print_speed_mm_s: 130.0,
            bed_temp_c: 100,
            nozzle_temp_c: 255,
        },
        "TPU" => FilamentSpec {
            material: "TPU",
            density_g_cm3: 1.21,
            default_cost_per_kg: 42.0,
            default_print_speed_mm_s: 45.0,
            bed_temp_c: 50,
            nozzle_temp_c: 230,
        },
        _ => FilamentSpec {
            material: "PETG",
            density_g_cm3: 1.27,
            default_cost_per_kg: 28.0,
            default_print_speed_mm_s: 125.0,
            bed_temp_c: 80,
            nozzle_temp_c: 245,
        },
    }
}

fn scene_aabb_mm(scene: &Scene) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for s in &scene.solids {
        for p in &s.positions {
            for i in 0..3 {
                let v = p[i] as f64;
                if v < lo[i] {
                    lo[i] = v;
                }
                if v > hi[i] {
                    hi[i] = v;
                }
            }
        }
    }
    if !lo[0].is_finite() {
        return ([0.0; 3], [0.0; 3]);
    }
    (lo, hi)
}

async fn post_cad_print(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CadPrintBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let spec = filament_spec_for(req.material.as_deref());
    let nozzle_mm = req
        .nozzle_mm
        .filter(|v| v.is_finite())
        .unwrap_or(0.4)
        .clamp(0.15, 1.2);
    let layer_height_mm = req
        .layer_height_mm
        .filter(|v| v.is_finite())
        .unwrap_or(0.2)
        .clamp(0.05, nozzle_mm * 0.85);
    let infill_pct = req
        .infill_pct
        .filter(|v| v.is_finite())
        .unwrap_or(25.0)
        .clamp(5.0, 100.0);
    let cost_per_kg = req
        .filament_cost_per_kg
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(spec.default_cost_per_kg);
    let machine_rate_hr = req
        .machine_rate_per_hr
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_FFF_MACHINE_RATE_PER_HR);
    let parts_per_bed = req.parts_per_bed.unwrap_or(1).clamp(1, 500);

    // Mode A: Sliced `.gcode` or `.gcode.3mf` toolpath via `bomcad-print::PrintFile`.
    if let Some(raw_gcode) = req.gcode.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let mut tmp = tempfile::Builder::new()
            .prefix("bomcad-print-")
            .suffix(".gcode")
            .tempfile()
            .map_err(|e| ApiV2Err::internal(format!("temp gcode error: {e}")))?;
        tmp.write_all(raw_gcode.as_bytes())
            .map_err(|e| ApiV2Err::internal(format!("writing temp gcode: {e}")))?;
        let pf = PrintFile::open(tmp.path())
            .map_err(|e| ApiV2Err::validation(format!("invalid gcode print file: {e}")))?;
        let tp = pf
            .read(1)
            .map_err(|e| ApiV2Err::validation(format!("parsing gcode toolpath failed: {e}")))?;
        let total_grams: f64 = tp.summary.filament.iter().map(|f| f.grams).sum();
        let total_meters: f64 = tp.summary.filament.iter().map(|f| f.metres).sum();
        let cost = compute_print_cost_breakdown(
            total_grams,
            tp.summary.seconds,
            cost_per_kg,
            machine_rate_hr,
            parts_per_bed,
        );
        return ok_v2(json!({
            "company": company.as_str(),
            "source": "gcode",
            "material": spec.material,
            "nozzle_mm": nozzle_mm,
            "layer_height_mm": layer_height_mm,
            "layer_count": tp.layers.len(),
            "parts_per_bed": cost.parts_per_bed,
            "filament_grams": cost.filament_grams,
            "filament_meters": (total_meters * 100.0).round() / 100.0,
            "print_time_minutes": cost.print_time_minutes,
            "print_time_hours": cost.print_time_hours,
            "bed_total_minutes": cost.bed_total_minutes,
            "filament_cost_per_kg": cost.filament_cost_per_kg,
            "machine_rate_per_hr": cost.machine_rate_per_hr,
            "material_cost": format_usd_cents(cost.material_cost_cents),
            "machine_cost": format_usd_cents(cost.machine_cost_cents),
            "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
            "bed_temp_c": spec.bed_temp_c,
            "nozzle_temp_c": spec.nozzle_temp_c,
        }));
    }

    // Check if an uploaded `file_id` is a `.gcode` or `.gcode.3mf` sliced file.
    if let Some(fid) = req
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, fid)?;
        let lower = meta.filename.to_ascii_lowercase();
        if lower.ends_with(".gcode") || lower.ends_with(".gcode.3mf") {
            let suffix = if lower.ends_with(".gcode.3mf") {
                ".gcode.3mf"
            } else {
                ".gcode"
            };
            let mut tmp = tempfile::Builder::new()
                .prefix("bomcad-print-")
                .suffix(suffix)
                .tempfile()
                .map_err(|e| ApiV2Err::internal(format!("temp print file error: {e}")))?;
            tmp.write_all(&bytes)
                .map_err(|e| ApiV2Err::internal(format!("writing temp print file: {e}")))?;
            let pf = PrintFile::open(tmp.path())
                .map_err(|e| ApiV2Err::validation(format!("invalid print file: {e}")))?;
            let tp = pf
                .read(1)
                .map_err(|e| ApiV2Err::validation(format!("parsing print toolpath failed: {e}")))?;
            let total_grams: f64 = tp.summary.filament.iter().map(|f| f.grams).sum();
            let total_meters: f64 = tp.summary.filament.iter().map(|f| f.metres).sum();
            let cost = compute_print_cost_breakdown(
                total_grams,
                tp.summary.seconds,
                cost_per_kg,
                machine_rate_hr,
                parts_per_bed,
            );
            return ok_v2(json!({
                "company": company.as_str(),
                "file_id": fid,
                "source": "sliced_file",
                "material": spec.material,
                "nozzle_mm": nozzle_mm,
                "layer_height_mm": layer_height_mm,
                "layer_count": tp.layers.len(),
                "parts_per_bed": cost.parts_per_bed,
                "filament_grams": cost.filament_grams,
                "filament_meters": (total_meters * 100.0).round() / 100.0,
                "print_time_minutes": cost.print_time_minutes,
                "print_time_hours": cost.print_time_hours,
                "bed_total_minutes": cost.bed_total_minutes,
                "filament_cost_per_kg": cost.filament_cost_per_kg,
                "machine_rate_per_hr": cost.machine_rate_per_hr,
                "material_cost": format_usd_cents(cost.material_cost_cents),
                "machine_cost": format_usd_cents(cost.machine_cost_cents),
                "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
                "bed_temp_c": spec.bed_temp_c,
                "nozzle_temp_c": spec.nozzle_temp_c,
            }));
        }
    }

    // Mode B: 3D CAD mesh scene FFF volumetric & layer estimator.
    let (inline_scene, scene_path) = match req.scene {
        Some(SceneOrPath::Inline(s)) => (Some(s), req.cad_path),
        Some(SceneOrPath::Path(p)) => (None, Some(p)),
        None => (None, req.cad_path),
    };
    let scene = resolve_scene_with_file_id(
        &state,
        &tenant,
        &db,
        &company,
        req.file_id.as_deref(),
        inline_scene,
        scene_path.as_deref(),
        "scene",
    )?;
    let cnc = analyze_scene(&scene, DisplayUnits::Mm, &StockAllowances::default());
    let (lo, hi) = scene_aabb_mm(&scene);
    let size_x_mm = (hi[0] - lo[0]).max(0.0);
    let size_y_mm = (hi[1] - lo[1]).max(0.0);
    let size_z_mm = (hi[2] - lo[2]).max(0.0);

    let solid_vol_mm3 = cnc.total_volume_mm3.max(0.0);
    let surf_area_mm2 = cnc.total_surface_area_mm2.max(0.0);
    // 3 perimeter walls (`3 * nozzle_mm` shell) + infill fraction of interior core + 6% purge/brim overhead.
    let shell_thickness_mm = nozzle_mm * 3.0;
    let shell_vol_mm3 = (surf_area_mm2 * shell_thickness_mm).min(solid_vol_mm3);
    let core_vol_mm3 = (solid_vol_mm3 - shell_vol_mm3).max(0.0);
    let extruded_vol_mm3 = (shell_vol_mm3 + core_vol_mm3 * (infill_pct / 100.0)) * 1.06;
    let extruded_vol_cm3 = extruded_vol_mm3 / 1000.0;
    let filament_grams = extruded_vol_cm3 * spec.density_g_cm3;
    // 1.75 mm filament cross-section area = pi * (0.875)^2 = 2.40528 mm^2.
    let filament_meters = (extruded_vol_mm3 / (std::f64::consts::PI * 0.875_f64 * 0.875_f64)) / 1000.0;

    let layer_count = if size_z_mm > 0.0 {
        (size_z_mm / layer_height_mm).ceil() as u32
    } else {
        1
    };
    // Volumetric extrusion flow rate (mm^3/s), capped by hotend melt capacity (~15 mm^3/s for 0.4mm).
    let max_flow_mm3_s = 15.0 * (nozzle_mm / 0.4).powi(2);
    let line_width_mm = nozzle_mm * 1.12;
    let nominal_flow_mm3_s = (line_width_mm * layer_height_mm * spec.default_print_speed_mm_s)
        .min(max_flow_mm3_s)
        .max(1.0);
    // Account for travel moves, retractions, acceleration, and first-layer slowdown (~1.45x + 6 min warmup).
    let extrusion_secs = extruded_vol_mm3 / nominal_flow_mm3_s;
    let print_time_secs = extrusion_secs * 1.45 + (layer_count as f64) * 1.2 + 360.0;
    let cost = compute_print_cost_breakdown(
        filament_grams,
        print_time_secs,
        cost_per_kg,
        machine_rate_hr,
        parts_per_bed,
    );

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": req.file_id,
        "source": "mesh_estimate",
        "solid_count": cnc.solid_count,
        "material": spec.material,
        "density_g_cm3": spec.density_g_cm3,
        "nozzle_mm": nozzle_mm,
        "layer_height_mm": layer_height_mm,
        "infill_pct": infill_pct,
        "parts_per_bed": cost.parts_per_bed,
        "bounding_box_mm": {
            "x": (size_x_mm * 100.0).round() / 100.0,
            "y": (size_y_mm * 100.0).round() / 100.0,
            "z": (size_z_mm * 100.0).round() / 100.0,
        },
        "solid_volume_cm3": (solid_vol_mm3 / 1000.0 * 100.0).round() / 100.0,
        "extruded_volume_cm3": (extruded_vol_cm3 * 100.0).round() / 100.0,
        "layer_count": layer_count,
        "filament_grams": cost.filament_grams,
        "filament_meters": (filament_meters * 100.0).round() / 100.0,
        "print_time_minutes": cost.print_time_minutes,
        "print_time_hours": cost.print_time_hours,
        "bed_total_minutes": cost.bed_total_minutes,
        "filament_cost_per_kg": cost.filament_cost_per_kg,
        "machine_rate_per_hr": cost.machine_rate_per_hr,
        "material_cost": format_usd_cents(cost.material_cost_cents),
        "machine_cost": format_usd_cents(cost.machine_cost_cents),
        "estimated_unit_cost": format_usd_cents(cost.estimated_unit_cost_cents),
        "bed_temp_c": spec.bed_temp_c,
        "nozzle_temp_c": spec.nozzle_temp_c,
    }))
}

// ============================================================================
// 9. GET /cad/materials-stock-overlay (MasterStore BOM + Unrestricted Stock + Remnants)
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct MaterialsOverlayQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
}

fn list_all_master_cad<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(map_erp_err_v2)
}

async fn get_cad_materials_stock_overlay(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<MaterialsOverlayQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let items = list_all_master_cad::<ItemRecord>(&db, &company)?;
    let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
    let stock_ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let remnant_ledger =
        RemnantLedger::project_from_store(db.as_ref(), &company).map_err(map_erp_err_v2)?;

    // Aggregate ONLY unrestricted, non-quarantined, non-ProjectQStock positions per part.
    let mut unrestricted_qty: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut unrestricted_val: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut excluded_quarantine_qty: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut excluded_project_q_qty: BTreeMap<String, Decimal> = BTreeMap::new();

    for pos in stock_ledger.positions() {
        if !principal
            .actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        let pid = pos.key.part_id.as_str().to_string();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                *unrestricted_qty.entry(pid.clone()).or_insert(Decimal::ZERO) += pos.available();
                *unrestricted_val.entry(pid).or_insert(Decimal::ZERO) += pos.total_value();
            }
            StockBucket::Quarantine | StockBucket::Blocked => {
                *excluded_quarantine_qty.entry(pid).or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::ProjectQStock(_) => {
                *excluded_project_q_qty.entry(pid).or_insert(Decimal::ZERO) += pos.on_hand;
            }
            _ => {}
        }
    }

    let mut remnants_by_part: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut active_remnants = Vec::new();
    for rem in remnant_ledger.all() {
        if !principal
            .actor
            .can_access_scope(&rem.company, Some(&rem.plant))
        {
            continue;
        }
        if rem.status != RemnantStatus::Available {
            continue;
        }
        let rj = json!({
            "remnant_id": rem.remnant_id,
            "part_id": rem.part_id.as_str(),
            "alloy": rem.alloy,
            "remaining_length_in": rem.remaining_length_in.to_string(),
            "remaining_value": rem.remaining_value.to_string(),
            "heat_number": rem.heat_number,
            "rack_location": rem.rack_location,
        });
        remnants_by_part
            .entry(rem.part_id.as_str().to_string())
            .or_default()
            .push(rj.clone());
        active_remnants.push(rj);
    }

    let scene_solid_names: Vec<String> = if let Some(fid) = query
        .file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (meta, bytes) = read_tenant_file_bytes(&state, &tenant, &db, &company, fid)?;
        load_scene_from_bytes(&bytes, &meta.filename)?
            .solids
            .into_iter()
            .map(|s| s.name)
            .collect()
    } else {
        Vec::new()
    };

    let bom_by_parent: BTreeMap<String, &BomRecord> = boms
        .iter()
        .map(|b| (b.parent_item_id.as_str().to_string(), b))
        .collect();

    let mut parts_out = Vec::new();
    let mut stock_map = serde_json::Map::new();

    for item in &items {
        let pid = item.id.as_str().to_string();
        let avail = unrestricted_qty.get(&pid).copied().unwrap_or(Decimal::ZERO);
        let val = unrestricted_val.get(&pid).copied().unwrap_or(Decimal::ZERO);
        let q_excl = excluded_quarantine_qty
            .get(&pid)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let proj_excl = excluded_project_q_qty
            .get(&pid)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let part_remnants = remnants_by_part.get(&pid).cloned().unwrap_or_default();
        let in_scene = scene_solid_names.is_empty()
            || scene_solid_names.iter().any(|n| {
                n.eq_ignore_ascii_case(&pid)
                    || n.eq_ignore_ascii_case(&item.sku)
                    || item
                        .cad_part_id
                        .as_deref()
                        .is_some_and(|cp| n.eq_ignore_ascii_case(cp))
            });
        let bom_components: Vec<Value> = bom_by_parent
            .get(&pid)
            .map(|b| {
                b.lines
                    .iter()
                    .map(|l| {
                        let cid = l.component_item_id.as_str();
                        json!({
                            "component_item_id": cid,
                            "qty_per": l.qty_per.to_string(),
                            "unit": l.unit,
                            "available_unrestricted": unrestricted_qty.get(cid).copied().unwrap_or(Decimal::ZERO).to_string(),
                            "remnant_count": remnants_by_part.get(cid).map(Vec::len).unwrap_or(0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        stock_map.insert(
            pid.clone(),
            json!({
                "available_unrestricted": avail.to_string(),
                "unrestricted_value": val.to_string(),
                "excluded_quarantine_qty": q_excl.to_string(),
                "excluded_project_q_qty": proj_excl.to_string(),
                "remnant_count": part_remnants.len(),
            }),
        );

        parts_out.push(json!({
            "part_id": pid,
            "sku": item.sku,
            "name": item.name,
            "kind": item.kind,
            "base_unit": item.base_unit,
            "cad_part_id": item.cad_part_id,
            "cad_digest": item.cad_digest,
            "in_active_model": in_scene,
            "available_unrestricted": avail.to_string(),
            "unrestricted_value": val.to_string(),
            "excluded_quarantine_qty": q_excl.to_string(),
            "excluded_project_q_qty": proj_excl.to_string(),
            "remnants": part_remnants,
            "bom_components": bom_components,
        }));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "file_id": query.file_id,
        "scene_solids": scene_solid_names,
        "parts": parts_out,
        "stock": Value::Object(stock_map),
        "remnants": active_remnants,
    }))
}

// ============================================================================
// 10. Persisted ECM ECO Governance, Workflows, CCB Sign-offs, Checklists & Comments
// ============================================================================

fn default_workflow_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EcoWorkflowStage {
    pub(crate) stage_id: String,
    pub(crate) name: String,
    #[serde(default = "default_stage_order")]
    pub(crate) order: u32,
    #[serde(default = "default_stage_mode")]
    pub(crate) mode: String,
    #[serde(default)]
    pub(crate) roles: Vec<String>,
    #[serde(default = "default_min_approvals")]
    pub(crate) min_approvals: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sla_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) escalation_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) escalation_user_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EcoWorkflowStagesEnvelope {
    #[serde(default = "default_workflow_version")]
    version: u32,
    stages: Vec<EcoWorkflowStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sla_hours: Option<u32>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EcoWorkflowChecklistTemplate {
    pub(crate) label: String,
    #[serde(default = "default_true_bool")]
    pub(crate) required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) linked_rule_id: Option<String>,
}

fn default_true_bool() -> bool {
    true
}

fn parse_workflow_stages_sla_and_version(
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

fn parse_workflow_stages_and_sla(row: &EcoWorkflowRow) -> (Vec<EcoWorkflowStage>, Option<u32>) {
    let (stages, sla, _) = parse_workflow_stages_sla_and_version(row);
    (stages, sla)
}

fn parse_workflow_stages(row: &EcoWorkflowRow) -> Vec<EcoWorkflowStage> {
    parse_workflow_stages_and_sla(row).0
}

fn encode_workflow_stages_json(
    stages: &[EcoWorkflowStage],
    workflow_sla_hours: Option<u32>,
    version: u32,
) -> Result<String, ApiV2Err> {
    let env = EcoWorkflowStagesEnvelope {
        version: version.max(1),
        stages: stages.to_vec(),
        sla_hours: workflow_sla_hours,
    };
    serde_json::to_string(&env)
        .map_err(|e| ApiV2Err::internal(format!("serializing workflow stages: {e}")))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EcoWorkflowSnapshot {
    pub(crate) eco_id: String,
    pub(crate) workflow_id: String,
    pub(crate) workflow_name: String,
    pub(crate) lane: String,
    #[serde(default = "default_workflow_version")]
    pub(crate) version: u32,
    pub(crate) stages: Vec<EcoWorkflowStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sla_hours: Option<u32>,
    #[serde(default)]
    pub(crate) required_checklist: Vec<EcoWorkflowChecklistTemplate>,
    #[serde(default)]
    pub(crate) required_artifacts: Vec<String>,
    #[serde(default = "default_true_bool")]
    pub(crate) block_self_approval: bool,
    pub(crate) captured_at: String,
}

fn snapshot_from_workflow_row(eco_id: &str, row: &EcoWorkflowRow) -> EcoWorkflowSnapshot {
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

fn workflow_row_from_snapshot(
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

pub(crate) fn capture_eco_workflow_snapshot(
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    eco_id: &str,
    row: &EcoWorkflowRow,
) -> Result<EcoWorkflowSnapshot, ApiV2Err> {
    let snap = snapshot_from_workflow_row(eco_id, row);
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        actor_id,
        CAD_WRITER_ID,
        "eco",
        eco_id,
        "eco.workflow_snapshot_captured",
        serde_json::to_value(&snap)
            .map_err(|e| ApiV2Err::internal(format!("serializing workflow snapshot: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;
    Ok(snap)
}

fn load_eco_workflow_snapshot(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
) -> Result<Option<EcoWorkflowRow>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".to_string()),
            aggregate_id: Some(eco_id.to_string()),
            event_type: Some("eco.workflow_snapshot_captured".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut latest: Option<EcoWorkflowSnapshot> = None;
    for ev in events {
        if let Ok(snap) = serde_json::from_value::<EcoWorkflowSnapshot>(ev.payload) {
            latest = Some(snap);
        }
    }
    Ok(latest.map(|s| workflow_row_from_snapshot(company, &s)))
}

fn load_all_eco_workflow_snapshots(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<BTreeMap<String, EcoWorkflowRow>, ApiV2Err> {
    let events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".to_string()),
            event_type: Some("eco.workflow_snapshot_captured".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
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

#[derive(Debug, Clone, Serialize)]
struct EcoSlaStatus {
    workflow_version: Option<u32>,
    active_stage_id: Option<String>,
    active_stage_name: Option<String>,
    active_stage_ids: Vec<String>,
    active_stage_names: Vec<String>,
    stage_entered_at: Option<String>,
    sla_hours: Option<u32>,
    sla_due_at: Option<String>,
    is_overdue: bool,
    escalation_role: Option<String>,
    escalation_user_id: Option<String>,
    escalation_id: Option<String>,
}

fn parse_rfc3339_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn compute_eco_sla_status(
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    signoffs: &[EcoSignoffRow],
    submitted_at: Option<DateTime<Utc>>,
    now_utc: DateTime<Utc>,
) -> EcoSlaStatus {
    let Some(wf) = workflow else {
        return EcoSlaStatus {
            workflow_version: None,
            active_stage_id: None,
            active_stage_name: None,
            active_stage_ids: Vec::new(),
            active_stage_names: Vec::new(),
            stage_entered_at: None,
            sla_hours: None,
            sla_due_at: None,
            is_overdue: false,
            escalation_role: None,
            escalation_user_id: None,
            escalation_id: None,
        };
    };
    let (raw_stages, wf_sla, version) = parse_workflow_stages_sla_and_version(wf);
    let mut indexed: Vec<(usize, EcoWorkflowStage)> = raw_stages.into_iter().enumerate().collect();
    indexed.sort_by_key(|(idx, st)| (st.order, *idx));
    let stages: Vec<EcoWorkflowStage> = indexed.into_iter().map(|(_, st)| st).collect();

    let status_lower = eco.status.trim().to_ascii_lowercase();
    if matches!(
        status_lower.as_str(),
        "approved" | "implemented" | "rejected" | "cancelled" | "canceled"
    ) {
        return EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: None,
            active_stage_name: None,
            active_stage_ids: Vec::new(),
            active_stage_names: Vec::new(),
            stage_entered_at: None,
            sla_hours: wf_sla,
            sla_due_at: None,
            is_overdue: false,
            escalation_role: None,
            escalation_user_id: None,
            escalation_id: None,
        };
    }

    let pending_stages: Vec<&EcoWorkflowStage> = stages
        .iter()
        .filter(|st| {
            let req_approvals = st.min_approvals.max(1) as usize;
            stage_approved_actor_count(&st.stage_id, signoffs) < req_approvals
        })
        .collect();
    let active_stages: Vec<&EcoWorkflowStage> = match pending_stages.first() {
        Some(first) => pending_stages
            .iter()
            .copied()
            .filter(|st| st.order == first.order)
            .collect(),
        None => Vec::new(),
    };
    let active_stage_ids: Vec<String> = active_stages
        .iter()
        .map(|st| st.stage_id.clone())
        .collect();
    let active_stage_names: Vec<String> = active_stages.iter().map(|st| st.name.clone()).collect();
    let joined_active_stage_name =
        (!active_stage_names.is_empty()).then(|| active_stage_names.join(", "));
    let primary_active = active_stages
        .iter()
        .copied()
        .min_by_key(|st| st.sla_hours.filter(|h| *h > 0).unwrap_or(u32::MAX))
        .or_else(|| active_stages.first().copied());

    if status_lower != "in_review" {
        let stage_sla_hours = active_stages
            .iter()
            .filter_map(|st| st.sla_hours.filter(|h| *h > 0))
            .min()
            .or(wf_sla);
        return EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: primary_active.map(|s| s.stage_id.clone()),
            active_stage_name: joined_active_stage_name,
            active_stage_ids,
            active_stage_names,
            stage_entered_at: None,
            sla_hours: stage_sla_hours,
            sla_due_at: None,
            is_overdue: false,
            escalation_role: primary_active.and_then(|s| s.escalation_role.clone()),
            escalation_user_id: primary_active.and_then(|s| s.escalation_user_id.clone()),
            escalation_id: None,
        };
    }

    let fallback_entered = submitted_at
        .or_else(|| eco.created_at.as_deref().and_then(parse_rfc3339_utc));

    if let Some(active) = primary_active {
        let prior_stage_ids: BTreeSet<&str> = stages
            .iter()
            .filter(|s| s.order < active.order)
            .map(|s| s.stage_id.as_str())
            .collect();
        let stage_entered_dt = if !prior_stage_ids.is_empty() {
            signoffs
                .iter()
                .filter(|sg| {
                    prior_stage_ids.contains(sg.stage_id.as_str())
                        && sg.decision.eq_ignore_ascii_case("approved")
                })
                .filter_map(|sg| parse_rfc3339_utc(&sg.created_at))
                .max()
                .or(fallback_entered)
        } else {
            fallback_entered
        };
        let stage_sla_hours = active_stages
            .iter()
            .filter_map(|st| st.sla_hours.filter(|h| *h > 0))
            .min()
            .or(wf_sla);
        let sla_due_dt = stage_entered_dt.and_then(|entered| {
            stage_sla_hours
                .filter(|h| *h > 0)
                .map(|h| entered + Duration::hours(i64::from(h)))
        });
        let is_overdue = sla_due_dt.is_some_and(|due| now_utc > due);
        EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: Some(active.stage_id.clone()),
            active_stage_name: joined_active_stage_name,
            active_stage_ids,
            active_stage_names,
            stage_entered_at: stage_entered_dt.map(|d| d.to_rfc3339()),
            sla_hours: stage_sla_hours,
            sla_due_at: sla_due_dt.map(|d| d.to_rfc3339()),
            is_overdue,
            escalation_role: active.escalation_role.clone(),
            escalation_user_id: active.escalation_user_id.clone(),
            escalation_id: None,
        }
    } else {
        let sla_due_dt = fallback_entered.and_then(|entered| {
            wf_sla
                .filter(|h| *h > 0)
                .map(|h| entered + Duration::hours(i64::from(h)))
        });
        let is_overdue = sla_due_dt.is_some_and(|due| now_utc > due);
        EcoSlaStatus {
            workflow_version: Some(version),
            active_stage_id: None,
            active_stage_name: None,
            active_stage_ids: Vec::new(),
            active_stage_names: Vec::new(),
            stage_entered_at: fallback_entered.map(|d| d.to_rfc3339()),
            sla_hours: wf_sla,
            sla_due_at: sla_due_dt.map(|d| d.to_rfc3339()),
            is_overdue,
            escalation_role: None,
            escalation_user_id: None,
            escalation_id: None,
        }
    }
}

fn infer_ccb_stage_department_and_role(stage: &EcoWorkflowStage) -> (&'static str, String) {
    let mut haystack = format!(
        "{} {}",
        stage.stage_id.to_ascii_lowercase(),
        stage.name.to_ascii_lowercase()
    );
    for r in &stage.roles {
        haystack.push(' ');
        haystack.push_str(&r.to_ascii_lowercase());
    }
    let department =
        if haystack.contains("quality") || haystack.contains("qa") || haystack.contains("capa") {
            "quality"
        } else if haystack.contains("manufacturing")
            || haystack.contains("planner")
            || haystack.contains("shop_floor")
            || haystack.contains("warehouse")
            || haystack.contains("operations")
            || haystack.contains("buyer")
            || haystack.contains("mfg")
        {
            "operations"
        } else if haystack.contains("finance") || haystack.contains("accountant") {
            "finance"
        } else if haystack.contains("sales") {
            "sales"
        } else {
            "engineering"
        };

    let role_label = stage
        .escalation_role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| match raw.to_ascii_lowercase().as_str() {
            "admin" => "Admin".to_string(),
            "engineer" => "Engineer".to_string(),
            "quality" | "quality_inspector" => "Quality Inspector".to_string(),
            "planner" => "Planner".to_string(),
            "manufacturing" | "shop_floor_operator" => "Shop Floor Operator".to_string(),
            "warehouse_operator" => "Warehouse Operator".to_string(),
            "accountant" => "Accountant".to_string(),
            "sales_rep" => "Sales Rep".to_string(),
            "buyer" => "Buyer".to_string(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| match department {
            "quality" => "Quality Inspector".to_string(),
            "operations" => "Planner".to_string(),
            "finance" => "Accountant".to_string(),
            "sales" => "Sales Rep".to_string(),
            _ => "Engineer".to_string(),
        });

    (department, role_label)
}

/// Emits an idempotent Escalations Hub ticket when an active CCB stage exceeds its SLA.
fn ensure_overdue_ccb_stage_escalation(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    sla: &EcoSlaStatus,
    now_utc: DateTime<Utc>,
) -> Result<Option<String>, ApiV2Err> {
    if !sla.is_overdue || !eco.status.trim().eq_ignore_ascii_case("in_review") {
        return Ok(None);
    }
    let Some(wf) = workflow else {
        return Ok(None);
    };
    let Some(ref active_stage_id) = sla.active_stage_id else {
        return Ok(None);
    };

    let (raw_stages, _, _) = parse_workflow_stages_sla_and_version(wf);
    let mut indexed: Vec<(usize, EcoWorkflowStage)> = raw_stages.into_iter().enumerate().collect();
    indexed.sort_by_key(|(idx, st)| (st.order, *idx));
    let sorted_stages: Vec<EcoWorkflowStage> = indexed.into_iter().map(|(_, st)| st).collect();
    let Some((pos, active_stage)) = sorted_stages
        .iter()
        .enumerate()
        .find(|(_, st)| st.stage_id == *active_stage_id)
    else {
        return Ok(None);
    };

    let stage_index = pos + 1;
    let escalation_id = format!("ESC-ECO-{}-S{}", eco.eco_id, stage_index);
    let existing = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("escalation".to_string()),
            aggregate_id: Some(escalation_id.clone()),
            event_type: Some("escalation.created".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    if !existing.is_empty() {
        return Ok(Some(escalation_id));
    }

    let (department, assignee_role) = infer_ccb_stage_department_and_role(active_stage);
    let sla_hours = sla.sla_hours.unwrap_or(24).max(1);
    let sla_due_dt = sla
        .sla_due_at
        .as_deref()
        .and_then(parse_rfc3339_utc)
        .unwrap_or(now_utc);
    let priority = match eco
        .priority
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("urgent" | "critical") => "urgent",
        _ => "high",
    };
    let title = format!("Overdue CCB stage: {} ({})", active_stage.name, eco.eco_id);
    let summary = format!(
        "ECO {} ({} {} -> {}) passed its {}h SLA at CCB stage '{}' (due {}).",
        eco.eco_id,
        eco.part_id.as_str(),
        eco.from_rev.as_str(),
        eco.to_rev.as_str(),
        sla_hours,
        active_stage.name,
        sla_due_dt.to_rfc3339(),
    );

    let payload = json!({
        "id": escalation_id,
        "department": department,
        "title": title,
        "summary": summary,
        "priority": priority,
        "status": "open",
        "pre_order": false,
        "entity_kind": "eco",
        "entity_id": eco.eco_id,
        "customer_id": eco.customer_id,
        "customer_name": null,
        "quote_id": null,
        "assignee_user_id": active_stage.escalation_user_id,
        "assignee_role": assignee_role,
        "sla_hours": sla_hours,
        "sla_due_at": sla_due_dt,
        "created_by": "system-ccb-sla",
        "created_by_display_name": "CCB SLA Monitor",
        "created_at": now_utc,
    });
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        "system-ccb-sla",
        CAD_WRITER_ID,
        "escalation",
        &escalation_id,
        "escalation.created",
        payload,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;
    Ok(Some(escalation_id))
}

fn enrich_eco_json_with_sla(eco: &EcoRecord, sla: &EcoSlaStatus) -> Value {
    let mut val = serde_json::to_value(eco).unwrap_or_else(|_| json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.insert("workflow_version".to_string(), json!(sla.workflow_version));
        obj.insert("active_stage_id".to_string(), json!(sla.active_stage_id));
        obj.insert("active_stage_name".to_string(), json!(sla.active_stage_name));
        obj.insert("active_stage_ids".to_string(), json!(sla.active_stage_ids));
        obj.insert(
            "active_stage_names".to_string(),
            json!(sla.active_stage_names),
        );
        obj.insert("stage_entered_at".to_string(), json!(sla.stage_entered_at));
        obj.insert("sla_hours".to_string(), json!(sla.sla_hours));
        obj.insert("sla_due_at".to_string(), json!(sla.sla_due_at));
        obj.insert("is_overdue".to_string(), json!(sla.is_overdue));
        obj.insert("escalation_role".to_string(), json!(sla.escalation_role));
        obj.insert("escalation_user_id".to_string(), json!(sla.escalation_user_id));
        obj.insert("escalation_id".to_string(), json!(sla.escalation_id));
    }
    val
}

fn parse_workflow_checklist_templates(row: &EcoWorkflowRow) -> Vec<EcoWorkflowChecklistTemplate> {
    if let Ok(typed) = serde_json::from_str::<Vec<EcoWorkflowChecklistTemplate>>(&row.required_checklist_json) {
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

fn parse_workflow_artifacts(row: &EcoWorkflowRow) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(&row.required_artifacts_json).unwrap_or_default()
}

fn serialize_eco_workflow(row: &EcoWorkflowRow) -> Value {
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

fn serialize_eco_comment(row: &EcoCommentRow) -> Value {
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

fn extract_at_mentions(text: &str) -> Vec<String> {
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

pub(crate) fn ensure_default_eco_workflows(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<EcoWorkflowRow>, ApiV2Err> {
    let existing = db
        .list_eco_workflows(company, None)
        .map_err(map_erp_err_v2)?;
    if !existing.is_empty() {
        return Ok(existing);
    }

    let now = Utc::now().to_rfc3339();
    let resolve_id = |base: &str| -> Result<String, ApiV2Err> {
        match db.get_eco_workflow(base).map_err(map_erp_err_v2)? {
            Some(found) if found.company != *company => {
                Ok(format!("{base}-{}", company.as_str()))
            }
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
        db.upsert_eco_workflow(wf).map_err(map_erp_err_v2)?;
    }

    db.list_eco_workflows(company, None).map_err(map_erp_err_v2)
}

fn resolve_live_workflow_for_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    fallback_to_default: bool,
) -> Result<Option<EcoWorkflowRow>, ApiV2Err> {
    if let Some(wf_id) = eco
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(wf) = db.get_eco_workflow(wf_id).map_err(map_erp_err_v2)?
            && wf.company == *company
        {
            return Ok(Some(wf));
        }
        // Seed defaults on demand if a caller referenced a built-in template before calling GET /workflows.
        let seeded = ensure_default_eco_workflows(db, company)?;
        if let Some(wf) = seeded.into_iter().find(|w| w.workflow_id == wf_id) {
            return Ok(Some(wf));
        }
    }
    if !fallback_to_default {
        return Ok(None);
    }
    let workflows = ensure_default_eco_workflows(db, company)?;
    if let Some(lane) = eco.lane.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(by_lane) = workflows
            .iter()
            .find(|w| w.lane.eq_ignore_ascii_case(lane))
            .cloned()
    {
        return Ok(Some(by_lane));
    }
    Ok(workflows
        .iter()
        .find(|w| w.is_default)
        .cloned()
        .or_else(|| workflows.into_iter().next()))
}

fn resolve_active_workflow_for_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    fallback_to_default: bool,
) -> Result<Option<EcoWorkflowRow>, ApiV2Err> {
    // Prefer the immutable workflow snapshot captured when the ECO was created/submitted so
    // subsequent edits to the workflow template NEVER mutate in-flight ECOs.
    if let Some(snapshot_row) = load_eco_workflow_snapshot(db, company, &eco.eco_id)? {
        let matches_requested = eco
            .workflow_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none_or(|wf_id| wf_id == snapshot_row.workflow_id);
        if matches_requested {
            return Ok(Some(snapshot_row));
        }
    }
    resolve_live_workflow_for_eco(db, company, eco, fallback_to_default)
}

fn actor_matches_stage_roles(actor_roles: &[Role], stage_roles: &[String]) -> bool {
    if actor_roles.contains(&Role::Admin) {
        return true;
    }
    if stage_roles.is_empty() {
        return actor_roles
            .iter()
            .any(|r| !matches!(r, Role::Auditor | Role::Agent));
    }
    for raw in stage_roles {
        match raw.trim().to_ascii_lowercase().as_str() {
            "admin" => {
                if actor_roles.contains(&Role::Admin) {
                    return true;
                }
            }
            "engineer" | "engineering" => {
                if actor_roles.contains(&Role::Engineer) {
                    return true;
                }
            }
            "quality" | "quality_inspector" | "qa" => {
                if actor_roles.contains(&Role::QualityInspector) {
                    return true;
                }
            }
            "manufacturing" | "production" | "mfg" | "planner" => {
                if actor_roles.contains(&Role::Planner)
                    || actor_roles.contains(&Role::ShopFloorOperator)
                {
                    return true;
                }
            }
            "operations" | "ops" => {
                if actor_roles.contains(&Role::Planner)
                    || actor_roles.contains(&Role::ShopFloorOperator)
                    || actor_roles.contains(&Role::WarehouseOperator)
                {
                    return true;
                }
            }
            "operator" | "shop_floor_operator" => {
                if actor_roles.contains(&Role::ShopFloorOperator) {
                    return true;
                }
            }
            "warehouse" | "warehouse_operator" => {
                if actor_roles.contains(&Role::WarehouseOperator) {
                    return true;
                }
            }
            "buyer" | "procurement" => {
                if actor_roles.contains(&Role::Buyer) {
                    return true;
                }
            }
            "accountant" | "finance" => {
                if actor_roles.contains(&Role::Accountant) {
                    return true;
                }
            }
            "sales" | "sales_rep" => {
                if actor_roles.contains(&Role::SalesRep) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn enforce_eco_separation_of_duties(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    principal: &bomcad_auth::AuthenticatedPrincipal,
    single_owner_override: bool,
    active_member_count: usize,
    solo_unmanaged_draft: bool,
) -> Result<bool, ApiV2Err> {
    // Default to blocking self-approval whenever no workflow explicitly disables it.
    let block_self = workflow.map(|wf| wf.block_self_approval).unwrap_or(true);
    if !block_self {
        return Ok(false);
    }
    if eco.drafted_by.as_deref() != Some(principal.user_id.as_str()) {
        return Ok(false);
    }
    if solo_unmanaged_draft {
        return Ok(false);
    }
    if single_owner_override
        && principal.actor.roles.contains(&Role::Admin)
        && active_member_count <= 1
    {
        let wf_label = workflow
            .map(|w| w.name.as_str())
            .unwrap_or("Default Engineering Change Governance");
        let audit_comment = EcoCommentRow {
            id: format!("CMT-OVERRIDE-{}", Uuid::now_v7()),
            eco_id: eco.eco_id.clone(),
            company: company.clone(),
            author_id: principal.user_id.clone(),
            author_name: principal.display_name.clone(),
            body: format!(
                "Single-owner administrator override applied by {} ({}) for self-approval under workflow '{}'.",
                principal.display_name, principal.user_id, wf_label
            ),
            mentions_json: "[]".to_string(),
            created_at: Utc::now().to_rfc3339(),
        };
        db.insert_eco_comment(&audit_comment)
            .map_err(map_erp_err_v2)?;
        return Ok(true);
    }
    Err(ApiV2Err::forbidden(
        "Separation of duties: the ECO author cannot self-approve",
    ))
}

fn is_cad_model_filename(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.ends_with(".mesh")
        || lower.ends_with(".glb")
        || lower.ends_with(".gltf")
        || lower.ends_with(".stl")
        || lower.ends_with(".step")
        || lower.ends_with(".stp")
        || lower.ends_with(".3mf")
        || lower.ends_with(".obj")
        || lower.ends_with(".iges")
        || lower.ends_with(".igs")
}

fn is_pdf_file(row: &TenantFileRow) -> bool {
    row.filename.trim().to_ascii_lowercase().ends_with(".pdf")
        || row.mime_type.to_ascii_lowercase().contains("pdf")
}

fn is_passing_fit_verdict(verdict: &str) -> bool {
    matches!(
        verdict.trim().to_ascii_lowercase().as_str(),
        "pass" | "passed" | "fits" | "clear"
    )
}

struct MissingRequiredArtifact {
    code: String,
    reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum VaultFileKind {
    CadModel,
    DrawingPdf,
    Other,
}

fn classify_vault_file_kind(row: &TenantFileRow) -> VaultFileKind {
    if is_cad_model_filename(&row.filename) {
        VaultFileKind::CadModel
    } else if is_pdf_file(row) {
        VaultFileKind::DrawingPdf
    } else {
        VaultFileKind::Other
    }
}

fn is_non_obsolete_file(row: &TenantFileRow) -> bool {
    !row.pdm_state.trim().eq_ignore_ascii_case("obsolete")
}

fn is_released_from_rev_file(row: &TenantFileRow, from_rev: &str, to_rev: &str) -> bool {
    let from = from_rev.trim();
    let to = to_rev.trim();
    if from.is_empty() || from.eq_ignore_ascii_case(to) {
        return false;
    }
    row.pdm_state.trim().eq_ignore_ascii_case("released")
        && row
            .revision
            .as_deref()
            .map(str::trim)
            .is_some_and(|r| !r.is_empty() && r.eq_ignore_ascii_case(from))
}

fn is_valid_eco_target_cad_file(row: &TenantFileRow, eco: &EcoRecord) -> bool {
    let before_id = eco
        .before_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    is_non_obsolete_file(row)
        && before_id != Some(row.file_id.as_str())
        && !is_released_from_rev_file(row, eco.from_rev.as_str(), eco.to_rev.as_str())
        && classify_vault_file_kind(row) == VaultFileKind::CadModel
}

fn validate_eco_after_file_id(
    db: &TenantDb,
    company: &CompanyCode,
    eco_from_rev: &str,
    eco_to_rev: &str,
    before_file_id: Option<&str>,
    after_file_id: Option<&str>,
) -> Result<(), ApiV2Err> {
    let Some(af) = after_file_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let bf = before_file_id.map(str::trim).filter(|s| !s.is_empty());
    if bf == Some(af) {
        return Err(ApiV2Err::validation(
            "after_file_id cannot match before_file_id; attach a new proposed 3D CAD file for the target revision",
        ));
    }
    if let Ok(row) = load_tenant_file_row(db, company, af) {
        if classify_vault_file_kind(&row) == VaultFileKind::DrawingPdf {
            return Err(ApiV2Err::validation(format!(
                "after_file_id ('{}') is for the proposed 3D CAD file, not a 2D drawing PDF; attach revised 2D drawing PDFs to the ECO via eco_id or revision '{}'",
                row.filename,
                eco_to_rev.trim()
            )));
        }
        if !is_non_obsolete_file(&row) {
            return Err(ApiV2Err::validation(format!(
                "after_file_id '{}' ('{}') is obsolete and cannot be used as the proposed target revision CAD file",
                row.file_id, row.filename
            )));
        }
        if is_released_from_rev_file(&row, eco_from_rev, eco_to_rev) {
            return Err(ApiV2Err::validation(format!(
                "after_file_id '{}' ('{}') is already released at Rev {}; upload a new proposed Rev {} 3D CAD file instead of reusing the released baseline file",
                row.file_id,
                row.filename,
                eco_from_rev.trim(),
                eco_to_rev.trim()
            )));
        }
    }
    Ok(())
}

fn file_belongs_to_eco_target_revision(f: &TenantFileRow, eco: &EcoRecord) -> bool {
    if !is_non_obsolete_file(f)
        || is_released_from_rev_file(f, eco.from_rev.as_str(), eco.to_rev.as_str())
    {
        return false;
    }
    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let before_file_id = eco
        .before_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if before_file_id == Some(f.file_id.as_str()) {
        return false;
    }
    if after_file_id == Some(f.file_id.as_str()) {
        return true;
    }
    let directly_linked_to_eco = f
        .linked_entity_kind
        .as_deref()
        .is_some_and(|k| k.trim().eq_ignore_ascii_case("eco"))
        && f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str());
    if directly_linked_to_eco {
        return true;
    }
    let tagged_to_rev = f
        .revision
        .as_deref()
        .map(str::trim)
        .is_some_and(|r| !r.is_empty() && r.eq_ignore_ascii_case(eco.to_rev.as_str()));
    if f.linked_entity_id.as_deref() == Some(eco.part_id.as_str()) && tagged_to_rev {
        return true;
    }
    let tagged_from_rev_only = f.revision.as_deref().map(str::trim).is_some_and(|r| {
        r.eq_ignore_ascii_case(eco.from_rev.as_str())
            && !r.eq_ignore_ascii_case(eco.to_rev.as_str())
    });
    f.eco_id.as_deref() == Some(eco.eco_id.as_str()) && !tagged_from_rev_only
}

fn check_missing_required_artifacts(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
) -> Result<Vec<MissingRequiredArtifact>, ApiV2Err> {
    let required = workflow.map(parse_workflow_artifacts).unwrap_or_default();
    if required.is_empty() {
        return Ok(Vec::new());
    }

    let company_files = db
        .list_tenant_files(company, None)
        .map_err(map_erp_err_v2)?;
    let target_files: Vec<&TenantFileRow> = company_files
        .iter()
        .filter(|f| file_belongs_to_eco_target_revision(f, eco))
        .collect();
    let linked_files: Vec<&TenantFileRow> = company_files
        .iter()
        .filter(|f| {
            is_non_obsolete_file(f)
                && (f.eco_id.as_deref() == Some(eco.eco_id.as_str())
                    || f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str())
                    || f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
                    || eco.after_file_id.as_deref() == Some(f.file_id.as_str()))
        })
        .collect();

    let needs_quality = required.iter().any(|r| {
        matches!(
            r.trim().to_ascii_lowercase().as_str(),
            "ncr_record" | "capa_record" | "inspection_plan"
        )
    });
    let quality_evidence = if needs_quality {
        Some(
            crate::v2::quality_routes::load_quality_artifact_evidence_for_eco(
                db,
                company,
                &eco.eco_id,
                &eco.part_id,
                eco.source_ncr_id.as_deref(),
                eco.source_capa_id.as_deref(),
            )?,
        )
    } else {
        None
    };

    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut missing = Vec::new();
    for raw_art in required {
        let art = raw_art.trim().to_ascii_lowercase();
        if art.is_empty() {
            continue;
        }
        let failure_reason: Option<String> = match art.as_str() {
            "cad_model" => {
                let present = target_files
                    .iter()
                    .any(|f| is_cad_model_filename(&f.filename));
                (!present).then(|| {
                    format!(
                        "Attach a revised 3D CAD model (.mesh, .step, .glb, .stl, or .3mf) for Rev {} to this ECO or part",
                        eco.to_rev.as_str()
                    )
                })
            }
            "drawing_pdf" | "drawing" => {
                let present = target_files.iter().any(|f| is_pdf_file(f));
                (!present).then(|| {
                    format!(
                        "Attach a revised 2D engineering drawing PDF for Rev {} to this ECO or part",
                        eco.to_rev.as_str()
                    )
                })
            }
            "fit_check" => match after_file_id {
                None => Some(
                    "Attach a revised 3D CAD model (after_file_id) and run a passing 3D clearance fit check on it".to_string(),
                ),
                Some(after_fid) => {
                    let runs = db
                        .list_cad_fit_runs(company, None, Some(after_fid))
                        .map_err(map_erp_err_v2)?;
                    match runs.first() {
                        Some(latest) if is_passing_fit_verdict(&latest.verdict) => None,
                        Some(latest) => Some(format!(
                            "Latest 3D clearance fit check on attached CAD file '{after_fid}' did not pass (verdict: '{}')",
                            latest.verdict
                        )),
                        None => Some(format!(
                            "Run a passing 3D clearance fit check on the attached revised CAD file '{after_fid}'"
                        )),
                    }
                }
            },
            "ncr_record" => {
                let present = quality_evidence
                    .as_ref()
                    .is_some_and(|q| q.has_linked_ncr);
                (!present).then(|| {
                    "Link an existing Non-Conformance Report (NCR) to this ECO".to_string()
                })
            }
            "capa_record" => {
                let present = quality_evidence
                    .as_ref()
                    .is_some_and(|q| q.has_linked_capa);
                (!present).then(|| {
                    "Link an existing Corrective and Preventive Action (CAPA) record to this ECO"
                        .to_string()
                })
            }
            "inspection_plan" => {
                let present = quality_evidence
                    .as_ref()
                    .is_some_and(|q| q.has_inspection_plan);
                (!present).then(|| {
                    format!(
                        "Register an active quality inspection plan for part '{}'",
                        eco.part_id.as_str()
                    )
                })
            }
            "bom_redline" => {
                let present = !eco.bom_changes.is_empty();
                (!present)
                    .then(|| "Add at least one BOM redline change to this ECO".to_string())
            }
            "routing_redline" => {
                let present = !eco.routing_changes.is_empty();
                (!present)
                    .then(|| "Add at least one routing redline change to this ECO".to_string())
            }
            other => {
                let present = linked_files.iter().any(|f| {
                    f.filename.to_ascii_lowercase().contains(other)
                        || f.linked_entity_kind
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case(other))
                        || f.doc_number
                            .as_deref()
                            .is_some_and(|d| d.to_ascii_lowercase().contains(other))
                });
                (!present)
                    .then(|| format!("Attach required artifact '{raw_art}' to this ECO or part"))
            }
        };
        if let Some(reason) = failure_reason {
            missing.push(MissingRequiredArtifact {
                code: raw_art,
                reason,
            });
        }
    }
    Ok(missing)
}

fn supersede_approved_signoffs(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
) -> Result<usize, ApiV2Err> {
    let existing = db
        .list_eco_signoffs(company, eco_id)
        .map_err(map_erp_err_v2)?;
    let mut count = 0usize;
    for mut s in existing {
        if s.decision.eq_ignore_ascii_case("approved") {
            s.decision = "superseded".to_string();
            s.comment = Some(match s.comment {
                Some(prev) if !prev.trim().is_empty() => format!("{prev} [superseded by revision]"),
                _ => "Superseded by revision request".to_string(),
            });
            db.insert_eco_signoff(&s).map_err(map_erp_err_v2)?;
            count += 1;
        }
    }
    Ok(count)
}

fn evaluate_eco_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> Result<Vec<Value>, ApiV2Err> {
    let gating_rules: Vec<CadFitRuleRow> = db
        .list_cad_fit_rules(company, Some(eco.part_id.as_str()))
        .map_err(map_erp_err_v2)?
        .into_iter()
        .filter(|r| r.gate_eco)
        .collect();
    if gating_rules.is_empty() {
        return Ok(Vec::new());
    }

    let runs = db
        .list_cad_fit_runs(company, None, None)
        .map_err(map_erp_err_v2)?;
    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let candidate_runs: Vec<&CadFitRunRow> = match after_file_id {
        Some(after_fid) => runs.iter().filter(|r| r.file_id == after_fid).collect(),
        None => runs.iter().collect(),
    };
    let company_files = db
        .list_tenant_files(company, None)
        .map_err(map_erp_err_v2)?;
    let has_cad_file = after_file_id.is_some()
        || company_files.iter().any(|f| {
            (f.eco_id.as_deref() == Some(eco.eco_id.as_str())
                || f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str())
                || f.linked_entity_id.as_deref() == Some(eco.part_id.as_str()))
                && is_cad_model_filename(&f.filename)
        });

    let mut failures = Vec::new();
    for rule in &gating_rules {
        // 1. Prefer the newest fit_rules_run containing an explicit result for this rule_id.
        let mut matched_rule_run: Option<(&CadFitRunRow, Value)> = None;
        for &run in &candidate_runs {
            if let Ok(parsed) = serde_json::from_str::<Value>(&run.results_json)
                && let Some(arr) = parsed.get("results").and_then(Value::as_array)
                && let Some(entry) = arr
                    .iter()
                    .find(|item| item.get("rule_id").and_then(Value::as_str) == Some(rule.rule_id.as_str()))
            {
                matched_rule_run = Some((run, entry.clone()));
                break;
            }
        }

        if let Some((run, entry)) = matched_rule_run {
            let passed = entry.get("passed").and_then(Value::as_bool).unwrap_or(false);
            if !passed {
                let reason = entry
                    .get("error")
                    .and_then(Value::as_str)
                    .or_else(|| entry.get("summary").and_then(Value::as_str))
                    .unwrap_or("CAD fit clearance rule failed");
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": run.run_id,
                    "verdict": "fail",
                    "reason": reason,
                }));
            }
            continue;
        }

        // 2. Fall back to newest clash/fit run matching the attached after_file_id (or part when unset).
        let part_run = candidate_runs.iter().copied().find(|r| {
            after_file_id.is_some_and(|fid| r.file_id == fid)
                || (after_file_id.is_none() && r.part_id == eco.part_id.as_str())
        });
        match part_run {
            Some(run)
                if matches!(
                    run.verdict.trim().to_ascii_lowercase().as_str(),
                    "fail" | "clash"
                ) =>
            {
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": run.run_id,
                    "verdict": run.verdict,
                    "reason": format!(
                        "Latest CAD fit/clash verification run '{}' returned '{}'",
                        run.run_id, run.verdict
                    ),
                }));
            }
            Some(run)
                if has_cad_file
                    && run.created_at < rule.created_at
                    && !run.verdict.eq_ignore_ascii_case("pass") =>
            {
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": run.run_id,
                    "verdict": "stale",
                    "reason": "No passing CAD fit verification run recorded since this gating rule was created",
                }));
            }
            None if has_cad_file => {
                let reason = match after_file_id {
                    Some(fid) => format!(
                        "No passing CAD fit verification run recorded for attached CAD file '{fid}'"
                    ),
                    None => "No passing CAD fit verification run recorded for attached CAD file"
                        .to_string(),
                };
                failures.push(json!({
                    "rule_id": rule.rule_id,
                    "rule_name": rule.name,
                    "run_id": null,
                    "verdict": "missing",
                    "reason": reason,
                }));
            }
            _ => {}
        }
    }
    Ok(failures)
}

fn enforce_eco_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> Result<(), ApiV2Err> {
    let failures = evaluate_eco_fit_rule_gates(db, company, eco)?;
    if failures.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = failures
        .iter()
        .filter_map(|f| f["rule_name"].as_str().map(ToOwned::to_owned))
        .collect();
    Err(ApiV2Err {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: "FIT_RULE_FAILED",
        message: format!(
            "ECO '{}' is blocked by failing CAD fit gate rule(s): {}",
            eco.eco_id,
            names.join(", ")
        ),
        details: json!({
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "failing_rules": failures,
        }),
    })
}

/// Evaluates checklist items carrying a `linked_rule_id` against `eco.after_file_id`.
/// Fails closed when `after_file_id` is absent or lacks a passing run for the linked rule.
fn evaluate_checklist_linked_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    checklist: &[EcoChecklistItemRow],
) -> Result<Vec<Value>, ApiV2Err> {
    let mut linked_items: Vec<(String, String)> = Vec::new();
    let mut seen_rule_ids: BTreeSet<String> = BTreeSet::new();

    if !checklist.is_empty() {
        for item in checklist {
            if let Some(rid) = item
                .linked_rule_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && seen_rule_ids.insert(rid.to_string())
            {
                linked_items.push((rid.to_string(), item.label.clone()));
            }
        }
    } else if let Some(wf) = workflow {
        for tmpl in parse_workflow_checklist_templates(wf) {
            if let Some(rid) = tmpl
                .linked_rule_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && seen_rule_ids.insert(rid.to_string())
            {
                linked_items.push((rid.to_string(), tmpl.label));
            }
        }
    }

    if linked_items.is_empty() {
        return Ok(Vec::new());
    }

    let all_rules = db
        .list_cad_fit_rules(company, None)
        .map_err(map_erp_err_v2)?;
    let rule_by_id: BTreeMap<&str, &CadFitRuleRow> = all_rules
        .iter()
        .map(|r| (r.rule_id.as_str(), r))
        .collect();
    let after_file_id = eco
        .after_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let file_runs = match after_file_id {
        Some(fid) => db
            .list_cad_fit_runs(company, None, Some(fid))
            .map_err(map_erp_err_v2)?,
        None => Vec::new(),
    };

    let mut failures = Vec::new();
    for (rule_id, checklist_label) in linked_items {
        let rule_name = rule_by_id
            .get(rule_id.as_str())
            .map(|r| r.name.as_str())
            .unwrap_or(checklist_label.as_str());

        let Some(after_fid) = after_file_id else {
            failures.push(json!({
                "rule_id": rule_id,
                "rule_name": rule_name,
                "checklist_label": checklist_label,
                "run_id": null,
                "verdict": "missing_cad",
                "reason": format!(
                    "Checklist item '{}' requires an attached after_file_id CAD model with a passing fit run for rule '{}'",
                    checklist_label, rule_id
                ),
            }));
            continue;
        };

        let mut matched_rule_run: Option<(&CadFitRunRow, Value)> = None;
        for run in &file_runs {
            if let Ok(parsed) = serde_json::from_str::<Value>(&run.results_json)
                && let Some(arr) = parsed.get("results").and_then(Value::as_array)
                && let Some(entry) = arr.iter().find(|item| {
                    item.get("rule_id").and_then(Value::as_str) == Some(rule_id.as_str())
                })
            {
                matched_rule_run = Some((run, entry.clone()));
                break;
            }
        }

        match matched_rule_run {
            Some((run, entry)) => {
                let passed = entry
                    .get("passed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let entry_state = entry
                    .get("state")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());
                let entry_clashed =
                    matches!(entry_state.as_deref(), Some("clashes" | "clash" | "fail"));
                if !passed || entry_clashed {
                    let reason = entry
                        .get("error")
                        .and_then(Value::as_str)
                        .or_else(|| entry.get("summary").and_then(Value::as_str))
                        .unwrap_or("Linked CAD fit rule failed with a clash or clearance violation");
                    failures.push(json!({
                        "rule_id": rule_id,
                        "rule_name": rule_name,
                        "checklist_label": checklist_label,
                        "run_id": run.run_id,
                        "verdict": entry_state.as_deref().unwrap_or("fail"),
                        "reason": reason,
                    }));
                }
            }
            None => {
                failures.push(json!({
                    "rule_id": rule_id,
                    "rule_name": rule_name,
                    "checklist_label": checklist_label,
                    "run_id": null,
                    "verdict": "missing",
                    "reason": format!(
                        "No passing CAD fit run recorded for rule '{}' on attached CAD file '{}'",
                        rule_id, after_fid
                    ),
                }));
            }
        }
    }

    Ok(failures)
}

fn enforce_checklist_linked_fit_rule_gates(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    checklist: &[EcoChecklistItemRow],
) -> Result<(), ApiV2Err> {
    let failures = evaluate_checklist_linked_fit_rule_gates(db, company, eco, workflow, checklist)?;
    if failures.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = failures
        .iter()
        .filter_map(|f| f["rule_name"].as_str().map(ToOwned::to_owned))
        .collect();
    Err(ApiV2Err {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code: "VALIDATION_ERROR",
        message: format!(
            "ECO '{}' cannot proceed until linked CAD fit rule(s) pass on the revised CAD file: {}",
            eco.eco_id,
            names.join(", ")
        ),
        details: json!({
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "after_file_id": eco.after_file_id,
            "failing_rules": failures,
        }),
    })
}

fn merge_fit_gate_failures(mut base: Vec<Value>, extra: Vec<Value>) -> Vec<Value> {
    let mut seen: BTreeSet<String> = base
        .iter()
        .filter_map(|v| v.get("rule_id").and_then(Value::as_str).map(ToOwned::to_owned))
        .collect();
    for item in extra {
        let key = item
            .get("rule_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if key.is_empty() || seen.insert(key) {
            base.push(item);
        }
    }
    base
}

struct WorkflowApprovalProgress {
    ready_to_approve: bool,
    remaining_stages: Vec<String>,
    incomplete_required_checklist_items: Vec<String>,
    incomplete_required_checklist_count: usize,
    missing_required_artifacts: Vec<String>,
    missing_required_artifact_reasons: Vec<Value>,
}

fn stage_approved_actor_count(stage_id: &str, signoffs: &[EcoSignoffRow]) -> usize {
    let mut latest_by_actor: BTreeMap<&str, &str> = BTreeMap::new();
    for s in signoffs {
        if s.stage_id == stage_id {
            latest_by_actor.insert(s.actor_id.as_str(), s.decision.as_str());
        }
    }
    latest_by_actor
        .values()
        .filter(|dec| dec.eq_ignore_ascii_case("approved"))
        .count()
}

fn evaluate_workflow_approval_progress(
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
    workflow: Option<&EcoWorkflowRow>,
    signoffs: &[EcoSignoffRow],
    checklist: &[EcoChecklistItemRow],
) -> Result<WorkflowApprovalProgress, ApiV2Err> {
    let incomplete_required_checklist_items: Vec<String> = if checklist.is_empty() {
        workflow
            .map(parse_workflow_checklist_templates)
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.required)
            .map(|t| t.label)
            .collect()
    } else {
        checklist
            .iter()
            .filter(|c| c.required && !c.completed)
            .map(|c| c.label.clone())
            .collect()
    };
    let incomplete_required_checklist_count = incomplete_required_checklist_items.len();
    let missing_checks = check_missing_required_artifacts(db, company, eco, workflow)?;
    let missing_required_artifacts: Vec<String> =
        missing_checks.iter().map(|m| m.code.clone()).collect();
    let missing_required_artifact_reasons: Vec<Value> = missing_checks
        .iter()
        .map(|m| {
            json!({
                "artifact": m.code,
                "reason": m.reason,
            })
        })
        .collect();

    let stages = workflow.map(parse_workflow_stages).unwrap_or_default();
    if stages.is_empty() {
        let has_any_approval = signoffs
            .iter()
            .any(|s| s.decision.eq_ignore_ascii_case("approved"));
        return Ok(WorkflowApprovalProgress {
            ready_to_approve: incomplete_required_checklist_count == 0
                && missing_required_artifacts.is_empty()
                && has_any_approval,
            remaining_stages: if has_any_approval {
                Vec::new()
            } else {
                vec!["approval".to_string()]
            },
            incomplete_required_checklist_items,
            incomplete_required_checklist_count,
            missing_required_artifacts,
            missing_required_artifact_reasons,
        });
    }

    let mut remaining_stages = Vec::new();
    for st in &stages {
        let required_approvals = st.min_approvals.max(1) as usize;
        let approved_count = stage_approved_actor_count(&st.stage_id, signoffs);
        if approved_count < required_approvals {
            remaining_stages.push(st.stage_id.clone());
        }
    }

    Ok(WorkflowApprovalProgress {
        ready_to_approve: incomplete_required_checklist_count == 0
            && missing_required_artifacts.is_empty()
            && remaining_stages.is_empty(),
        remaining_stages,
        incomplete_required_checklist_items,
        incomplete_required_checklist_count,
        missing_required_artifacts,
        missing_required_artifact_reasons,
    })
}

#[derive(Debug, Default, Deserialize)]
struct ListEcosQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    lane: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    eco_id: Option<String>,
    part_id: String,
    from_rev: String,
    to_rev: String,
    title: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    process_kind: Option<String>,
    #[serde(default)]
    before_file_id: Option<String>,
    #[serde(default)]
    after_file_id: Option<String>,
    #[serde(default)]
    affected_op_seq: Option<u32>,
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

#[derive(Debug, Default, Deserialize)]
struct PatchEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    part_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    from_rev: Option<String>,
    #[serde(default)]
    to_rev: Option<String>,
    #[serde(default)]
    process_kind: Option<String>,
    #[serde(default)]
    before_file_id: Option<String>,
    #[serde(default)]
    after_file_id: Option<String>,
    #[serde(default)]
    affected_op_seq: Option<u32>,
    #[serde(default)]
    bom_changes: Option<Vec<EcoBomChangeRecord>>,
    #[serde(default)]
    routing_changes: Option<Vec<EcoRoutingChangeRecord>>,
    #[serde(default)]
    effective_date: Option<String>,
    #[serde(default)]
    workflow_id: Option<String>,
    #[serde(default)]
    lane: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    external_issue_key: Option<String>,
    #[serde(default)]
    sales_order_id: Option<String>,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SubmitEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    workflow_id: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ApproveEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    single_owner_override: bool,
}

#[derive(Debug, Deserialize)]
struct RejectEcoBody {
    #[serde(default)]
    company: Option<String>,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct RequestChangesEcoBody {
    #[serde(default)]
    company: Option<String>,
    note: String,
}

#[derive(Debug, Default, Deserialize)]
struct ImplementEcoBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    place_mes_hold: Option<bool>,
    #[serde(default)]
    bump_item_rev: Option<bool>,
    #[serde(default)]
    pub bom_changes: Vec<EcoBomChangeRecord>,
    #[serde(default)]
    pub routing_changes: Vec<EcoRoutingChangeRecord>,
}

#[derive(Debug, Deserialize)]
struct PushWorkOrdersEcoBody {
    #[serde(default)]
    company: Option<String>,
    work_order_ids: Vec<String>,
}

fn parse_tolerant_bom_changes(val: &Value) -> Vec<EcoBomChangeRecord> {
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

fn eco_row_to_record(row: EcoRow) -> EcoRecord {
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

fn load_company_ecos(db: &TenantDb, company: &CompanyCode) -> Result<Vec<EcoRecord>, ApiV2Err> {
    let rows = db
        .list_ecos(company, None, None)
        .map_err(map_erp_err_v2)?;
    Ok(rows.into_iter().map(eco_row_to_record).collect())
}

fn find_company_eco(
    db: &TenantDb,
    company: &CompanyCode,
    eco_id: &str,
) -> Result<EcoRecord, ApiV2Err> {
    load_company_ecos(db, company)?
        .into_iter()
        .find(|e| e.eco_id == eco_id)
        .ok_or_else(|| ApiV2Err::not_found(format!("ECO '{eco_id}' not found")))
}

fn validate_eco_bom_changes(changes: &[EcoBomChangeRecord]) -> Result<(), ApiV2Err> {
    for (idx, ch) in changes.iter().enumerate() {
        let part = ch.part_id.as_str().trim();
        if part.is_empty() {
            return Err(ApiV2Err::validation(format!(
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
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('add' for '{part}') qty_per must be positive",
                        idx + 1
                    )));
                }
            }
            "remove" => {}
            "change_qty" | "update_qty" => {
                if !ch.qty_per.is_some_and(|q| q > Decimal::ZERO) {
                    return Err(ApiV2Err::validation(format!(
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
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('replace_part' for '{part}') requires replacement_part_id",
                        idx + 1
                    )));
                }
                if let Some(q) = ch.qty_per
                    && q <= Decimal::ZERO
                {
                    return Err(ApiV2Err::validation(format!(
                        "BOM change {} ('replace_part' for '{part}') qty_per must be positive",
                        idx + 1
                    )));
                }
            }
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported BOM change action '{other}'; expected add, remove, change_qty, or replace_part"
                )));
            }
        }
    }
    Ok(())
}

fn validate_eco_routing_changes(changes: &[EcoRoutingChangeRecord]) -> Result<(), ApiV2Err> {
    for (idx, ch) in changes.iter().enumerate() {
        if ch.seq == 0 {
            return Err(ApiV2Err::validation(format!(
                "Routing change {} must specify a positive operation sequence (seq >= 1)",
                idx + 1
            )));
        }
        if let Some(setup) = ch.setup_min
            && setup < Decimal::ZERO
        {
            return Err(ApiV2Err::validation(format!(
                "Routing change {} setup_min cannot be negative",
                idx + 1
            )));
        }
        if let Some(run) = ch.run_min_per_unit
            && run < Decimal::ZERO
        {
            return Err(ApiV2Err::validation(format!(
                "Routing change {} run_min_per_unit cannot be negative",
                idx + 1
            )));
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" | "update" | "modify" | "remove" | "delete" => {}
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported routing change action '{other}'; expected add, update, or remove"
                )));
            }
        }
    }
    Ok(())
}

fn apply_eco_bom_changes_to_lines(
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

fn apply_eco_routing_changes_to_ops(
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

fn build_revision_bom_lines(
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

// ---- ECO Workflows CRUD ----

#[derive(Debug, Default, Deserialize)]
struct ListWorkflowsQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    lane: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpsertEcoWorkflowBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    workflow_id: Option<String>,
    name: String,
    #[serde(default = "default_workflow_lane")]
    lane: String,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    sla_hours: Option<u32>,
    #[serde(default)]
    stages: Vec<EcoWorkflowStage>,
    #[serde(default)]
    required_checklist: Vec<EcoWorkflowChecklistTemplate>,
    #[serde(default)]
    required_artifacts: Vec<String>,
    #[serde(default = "default_true_bool")]
    block_self_approval: bool,
    #[serde(default)]
    is_default: bool,
}

fn default_workflow_lane() -> String {
    "standard_ccb".to_string()
}

fn normalize_workflow_stages(
    mut stages: Vec<EcoWorkflowStage>,
    wf_mode: Option<&str>,
) -> Vec<EcoWorkflowStage> {
    let wf_is_sequential = wf_mode
        .map(str::trim)
        .is_some_and(|m| m.eq_ignore_ascii_case("sequential"));
    for (idx, st) in stages.iter_mut().enumerate() {
        if st.order == 0 {
            st.order = (idx as u32) + 1;
        }
        if wf_is_sequential {
            st.mode = "sequential".to_string();
        }
    }
    stages
}

fn clear_prior_default_workflows(
    db: &TenantDb,
    company: &CompanyCode,
    keep_workflow_id: &str,
    now: &str,
) -> Result<(), ApiV2Err> {
    let existing = db
        .list_eco_workflows(company, None)
        .map_err(map_erp_err_v2)?;
    for mut other in existing {
        if other.workflow_id != keep_workflow_id && other.is_default {
            other.is_default = false;
            other.updated_at = now.to_string();
            db.upsert_eco_workflow(&other).map_err(map_erp_err_v2)?;
        }
    }
    Ok(())
}

async fn get_ecm_workflows(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListWorkflowsQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let _ = ensure_default_eco_workflows(&db, &company)?;
    let rows = db
        .list_eco_workflows(&company, query.lane.as_deref())
        .map_err(map_erp_err_v2)?;
    let workflows: Vec<Value> = rows.iter().map(serialize_eco_workflow).collect();

    ok_v2(json!({
        "company": company.as_str(),
        "workflows": workflows,
    }))
}

async fn post_ecm_workflow(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_write_role_before_parse(&principal, Permission::ApproveEco)?;
    let req: UpsertEcoWorkflowBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiV2Err::validation("workflow name must not be empty"));
    }
    let workflow_id = match req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("WF-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("WF-CUSTOM-{seq:04}")
        }
    };
    let now = Utc::now().to_rfc3339();
    if req.is_default {
        clear_prior_default_workflows(&db, &company, &workflow_id, &now)?;
    }
    let normalized_stages = normalize_workflow_stages(req.stages, req.mode.as_deref());
    let stages_json = encode_workflow_stages_json(&normalized_stages, req.sla_hours, 1)?;
    let row = EcoWorkflowRow {
        workflow_id,
        company: company.clone(),
        name: name.to_string(),
        lane: req.lane.trim().to_string(),
        stages_json,
        required_checklist_json: serde_json::to_string(&req.required_checklist)
            .map_err(|e| ApiV2Err::internal(format!("serializing workflow checklist: {e}")))?,
        required_artifacts_json: serde_json::to_string(&req.required_artifacts)
            .map_err(|e| ApiV2Err::internal(format!("serializing workflow artifacts: {e}")))?,
        block_self_approval: req.block_self_approval,
        is_default: req.is_default,
        created_at: now.clone(),
        updated_at: now,
    };
    db.upsert_eco_workflow(&row).map_err(map_erp_err_v2)?;

    let serialized = serialize_eco_workflow(&row);
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco_workflow",
        &row.workflow_id,
        "eco_workflow.created",
        serialized.clone(),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    created_v2(json!({
        "workflow": serialized,
    }))
}

async fn put_ecm_workflow(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, workflow_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_write_role_before_parse(&principal, Permission::ApproveEco)?;
    let req: UpsertEcoWorkflowBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiV2Err::validation("workflow name must not be empty"));
    }
    let existing = db.get_eco_workflow(&workflow_id).map_err(map_erp_err_v2)?;
    if let Some(ref ex) = existing
        && ex.company != company
    {
        return Err(ApiV2Err::not_found(format!(
            "ECO workflow '{workflow_id}' not found"
        )));
    }
    let prev_version = existing
        .as_ref()
        .map(|ex| parse_workflow_stages_sla_and_version(ex).2);
    let next_version = prev_version.map(|v| v.saturating_add(1)).unwrap_or(1);

    let now = Utc::now().to_rfc3339();
    if req.is_default {
        clear_prior_default_workflows(&db, &company, &workflow_id, &now)?;
    }
    let normalized_stages = normalize_workflow_stages(req.stages, req.mode.as_deref());
    let stages_json =
        encode_workflow_stages_json(&normalized_stages, req.sla_hours, next_version)?;
    let prev_serialized = existing.as_ref().map(serialize_eco_workflow);
    let row = EcoWorkflowRow {
        workflow_id,
        company: company.clone(),
        name: name.to_string(),
        lane: req.lane.trim().to_string(),
        stages_json,
        required_checklist_json: serde_json::to_string(&req.required_checklist)
            .map_err(|e| ApiV2Err::internal(format!("serializing workflow checklist: {e}")))?,
        required_artifacts_json: serde_json::to_string(&req.required_artifacts)
            .map_err(|e| ApiV2Err::internal(format!("serializing workflow artifacts: {e}")))?,
        block_self_approval: req.block_self_approval,
        is_default: req.is_default,
        created_at: existing
            .as_ref()
            .map(|e| e.created_at.clone())
            .unwrap_or_else(|| now.clone()),
        updated_at: now,
    };
    db.upsert_eco_workflow(&row).map_err(map_erp_err_v2)?;

    let serialized = serialize_eco_workflow(&row);
    let changed_fields = diff_workflow_fields(prev_serialized.as_ref(), &serialized);
    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco_workflow",
        &row.workflow_id,
        "eco_workflow.updated",
        json!({
            "workflow_id": row.workflow_id,
            "previous_version": prev_version,
            "version": next_version,
            "changed_fields": changed_fields,
            "workflow": serialized.clone(),
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "workflow": serialized,
    }))
}

fn diff_workflow_fields(prev: Option<&Value>, next: &Value) -> Vec<String> {
    const FIELDS: &[&str] = &[
        "name",
        "lane",
        "stages",
        "sla_hours",
        "required_checklist",
        "required_artifacts",
        "block_self_approval",
        "is_default",
    ];
    let Some(prev_val) = prev else {
        return FIELDS.iter().map(|f| (*f).to_string()).collect();
    };
    let mut changed = Vec::new();
    for &field in FIELDS {
        if prev_val.get(field) != next.get(field) {
            changed.push(field.to_string());
        }
    }
    changed
}

#[derive(Debug, Default, Deserialize)]
struct WorkflowAuditQuery {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    workflow_id: Option<String>,
}

async fn get_ecm_workflows_audit(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<WorkflowAuditQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let wf_filter = query
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut raw_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco_workflow".to_string()),
            aggregate_id: wf_filter,
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    raw_events.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.seq.cmp(&b.seq)));

    let member_names = build_member_display_name_map(&state, &tenant);
    let mut prior_snapshot_by_wf: BTreeMap<String, Value> = BTreeMap::new();
    let mut entries: Vec<Value> = Vec::new();
    for ev in raw_events {
        let action = match ev.event_type.as_str() {
            "eco_workflow.created" | "ecm.workflow_created" => "created",
            "eco_workflow.updated" | "ecm.workflow_updated" => "updated",
            "eco_workflow.deleted" | "ecm.workflow_deleted" => "deleted",
            _ => continue,
        };
        let workflow_id = ev
            .payload
            .get("workflow_id")
            .and_then(Value::as_str)
            .unwrap_or(&ev.aggregate_id)
            .to_string();
        let current_wf_val = match action {
            "created" => ev.payload.get("workflow").unwrap_or(&ev.payload).clone(),
            "updated" => ev
                .payload
                .get("workflow")
                .cloned()
                .unwrap_or_else(|| ev.payload.clone()),
            "deleted" => ev
                .payload
                .get("deleted_workflow")
                .cloned()
                .unwrap_or(Value::Null),
            _ => Value::Null,
        };
        let workflow_name = current_wf_val
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let version = ev
            .payload
            .get("version")
            .and_then(Value::as_u64)
            .or_else(|| current_wf_val.get("version").and_then(Value::as_u64))
            .unwrap_or(1);
        let previous_version = ev.payload.get("previous_version").and_then(Value::as_u64);

        let changed_fields: Vec<String> = if let Some(arr) = ev
            .payload
            .get("changed_fields")
            .and_then(Value::as_array)
        {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        } else {
            match action {
                "created" => diff_workflow_fields(None, &current_wf_val),
                "updated" => diff_workflow_fields(
                    prior_snapshot_by_wf.get(&workflow_id),
                    &current_wf_val,
                ),
                "deleted" => vec!["deleted".to_string()],
                _ => Vec::new(),
            }
        };

        if !current_wf_val.is_null() {
            prior_snapshot_by_wf.insert(workflow_id.clone(), current_wf_val);
        }

        let actor_name =
            resolve_optional_actor_display_name(&state, Some(&member_names), &ev.actor_id);
        entries.push(json!({
            "event_id": ev.id.to_string(),
            "seq": ev.seq,
            "event_type": ev.event_type,
            "action": action,
            "workflow_id": workflow_id,
            "workflow_name": workflow_name,
            "version": version,
            "previous_version": previous_version,
            "changed_fields": changed_fields,
            "actor_id": ev.actor_id,
            "actor_name": actor_name,
            "occurred_at": ev.occurred_at.to_rfc3339(),
            "payload": ev.payload,
        }));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "count": entries.len(),
        "audit": entries,
        "events": entries,
    }))
}

async fn delete_ecm_workflow(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, workflow_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;

    let Some(existing_row) = db
        .get_eco_workflow(&workflow_id)
        .map_err(map_erp_err_v2)?
        .filter(|w| w.company == company)
    else {
        return Err(ApiV2Err::not_found(format!(
            "ECO workflow '{workflow_id}' not found"
        )));
    };

    let open_referencing_ecos: Vec<String> = load_company_ecos(&db, &company)?
        .into_iter()
        .filter(|e| {
            e.workflow_id.as_deref() == Some(workflow_id.as_str())
                && !matches!(
                    e.status.trim().to_ascii_lowercase().as_str(),
                    "implemented" | "cancelled" | "canceled" | "rejected"
                )
        })
        .map(|e| e.eco_id)
        .collect();
    if !open_referencing_ecos.is_empty() {
        return Err(ApiV2Err::conflict_with_details(
            format!(
                "Cannot delete workflow '{}' while referenced by {} open ECO(s): {}",
                workflow_id,
                open_referencing_ecos.len(),
                open_referencing_ecos.join(", ")
            ),
            json!({
                "workflow_id": workflow_id,
                "open_eco_ids": open_referencing_ecos,
            }),
        ));
    }

    let deleted = db
        .delete_eco_workflow(&workflow_id)
        .map_err(map_erp_err_v2)?;

    if deleted {
        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &principal.actor.id,
            CAD_WRITER_ID,
            "eco_workflow",
            &workflow_id,
            "eco_workflow.deleted",
            json!({
                "workflow_id": workflow_id,
                "deleted_by": principal.user_id,
                "deleted_workflow": serialize_eco_workflow(&existing_row),
            }),
        );
        db.append(&[ev]).map_err(map_erp_err_v2)?;
    }

    ok_v2(json!({
        "deleted": deleted,
        "workflow_id": workflow_id,
    }))
}

// ---- ECO List / Create / Detail / Patch / Lifecycle ----

async fn get_ecm_ecos(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<ListEcosQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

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

    let ecos_raw: Vec<EcoRecord> = load_company_ecos(&db, &company)?
        .into_iter()
        .filter(|e| status_filter.is_none_or(|st| e.status.eq_ignore_ascii_case(st)))
        .filter(|e| {
            lane_filter.is_none_or(|ln| e.lane.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(ln)))
        })
        .collect();

    let snapshots = load_all_eco_workflow_snapshots(&db, &company)?;
    let live_workflows: BTreeMap<String, EcoWorkflowRow> = db
        .list_eco_workflows(&company, None)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .map(|w| (w.workflow_id.clone(), w))
        .collect();
    let submitted_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".to_string()),
            event_type: Some("eco.submitted".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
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
            db.list_eco_signoffs(&company, &eco.eco_id)
                .map_err(map_erp_err_v2)?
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
                ensure_overdue_ccb_stage_escalation(&db, &company, eco, wf_opt, &sla, now_utc)?;
        }
        ecos.push(enrich_eco_json_with_sla(eco, &sla));
    }

    ok_v2(json!({
        "company": company.as_str(),
        "ecos": ecos,
    }))
}

async fn post_ecm_eco(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_write_role_before_parse(&principal, Permission::WriteDraft)?;
    let req: CreateEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let part_id = req.part_id.trim();
    if part_id.is_empty() {
        return Err(ApiV2Err::validation("part_id must not be empty"));
    }
    if req.title.trim().is_empty() {
        return Err(ApiV2Err::validation("title must not be empty"));
    }
    let _ = parse_process_kind(req.process_kind.as_deref())?;
    validate_eco_bom_changes(&req.bom_changes)?;
    validate_eco_routing_changes(&req.routing_changes)?;
    validate_eco_after_file_id(
        &db,
        &company,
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
            let seq = db
                .next_sequence(&format!("ECO-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("ECO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };

    let trim_opt = |opt: Option<String>| -> Option<String> {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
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
        process_kind: trim_opt(req.process_kind).or_else(|| Some("subtractive_cnc".to_string())),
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
        drafted_by: Some(principal.user_id.clone()),
        rejected_reason: None,
        changes_requested_note: None,
        created_at: Some(Utc::now().to_rfc3339()),
    };

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.created",
        serde_json::to_value(&eco)
            .map_err(|e| ApiV2Err::internal(format!("serializing eco.created: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    // Snapshot workflow version, stages, and checklist templates onto the ECO at creation time
    // when a workflow is explicitly specified so editing the workflow later never mutates it.
    let mut workflow_version: Option<u32> = None;
    if eco.workflow_id.is_some()
        && let Some(wf) = resolve_live_workflow_for_eco(&db, &company, &eco, false)?
    {
        let snap =
            capture_eco_workflow_snapshot(&db, &company, &principal.actor.id, &eco_id, &wf)?;
        workflow_version = Some(snap.version);
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.created",
            "company": company.as_str(),
            "eco_id": eco_id,
            "part_id": part_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "eco_id": eco_id,
        "eco": eco,
        "workflow_version": workflow_version,
    }))
}

async fn get_ecm_eco_detail(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let eco = find_company_eco(&db, &company, &eco_id)?;
    let workflow = resolve_active_workflow_for_eco(&db, &company, &eco, true)?;
    let signoffs = db
        .list_eco_signoffs(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let checklist = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let comments_raw = db
        .list_eco_comments(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let comments: Vec<Value> = comments_raw.iter().map(serialize_eco_comment).collect();

    let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
    let current_bom_lines: Vec<BomLineRecord> = select_active_bom_for_eco(&boms, &eco)
        .map(|b| b.lines.clone())
        .unwrap_or_default();

    let all_items = list_all_master_cad::<ItemRecord>(&db, &company)?;
    let cost_by_part: BTreeMap<String, Decimal> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();
    let effective_date = eco
        .effective_date
        .unwrap_or_else(|| Utc::now().date_naive());
    let before_bom = build_revision_bom_lines(&current_bom_lines, effective_date, &cost_by_part);
    let mut simulated_after_lines = current_bom_lines.clone();
    if !eco.bom_changes.is_empty() {
        apply_eco_bom_changes_to_lines(
            &mut simulated_after_lines,
            &eco.bom_changes,
            effective_date,
            eco.effective_date.is_some(),
        );
    }
    let after_bom = build_revision_bom_lines(&simulated_after_lines, effective_date, &cost_by_part);

    let currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|c| c.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);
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
    let open_pos = hydrate_open_purchase_orders(&db, &company, currency, Vec::new())?;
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

    let open_work_orders: Vec<WorkOrderRecord> =
        list_all_master_cad::<WorkOrderRecord>(&db, &company)?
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

    let mut raw_audit_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_id: Some(eco_id.clone()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let eco_typed_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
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
    let member_names = build_member_display_name_map(&state, &tenant);
    let audit_events: Vec<Value> = raw_audit_events
        .into_iter()
        .map(|ev| {
            let actor_name =
                resolve_optional_actor_display_name(&state, Some(&member_names), &ev.actor_id);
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
    let mut sla = compute_eco_sla_status(
        &eco,
        workflow.as_ref(),
        &signoffs,
        submitted_at,
        now_utc,
    );
    if sla.is_overdue {
        sla.escalation_id = ensure_overdue_ccb_stage_escalation(
            &db,
            &company,
            &eco,
            workflow.as_ref(),
            &sla,
            now_utc,
        )?;
    }
    let enriched_eco = enrich_eco_json_with_sla(&eco, &sla);

    let progress = evaluate_workflow_approval_progress(
        &db,
        &company,
        &eco,
        workflow.as_ref(),
        &signoffs,
        &checklist,
    )?;
    let fit_gate_failures = merge_fit_gate_failures(
        evaluate_eco_fit_rule_gates(&db, &company, &eco)?,
        evaluate_checklist_linked_fit_rule_gates(
            &db,
            &company,
            &eco,
            workflow.as_ref(),
            &checklist,
        )?,
    );
    let special_order_impact = compute_special_order_eco_impact(&state, &db, &company, &eco)?;

    let serialized_signoffs: Vec<Value> = signoffs
        .iter()
        .map(|s| serialize_eco_signoff(&state, Some(&member_names), s))
        .collect();
    let serialized_checklist: Vec<Value> = checklist
        .iter()
        .map(|c| serialize_eco_checklist_item(&state, Some(&member_names), c))
        .collect();

    ok_v2(json!({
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
    }))
}

// ============================================================================
// Special-Order ECO Impact Rollup & Sales Order Linkage
// ============================================================================

#[derive(Debug, Deserialize)]
struct LinkEcoSalesOrderBody {
    #[serde(default)]
    company: Option<String>,
    sales_order_id: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    customer_notified: Option<bool>,
}

#[derive(Debug, Clone)]
struct ExplicitEcoSoLink {
    reason: Option<String>,
    customer_notified: bool,
    linked_by: Option<String>,
    linked_by_name: Option<String>,
    linked_at: Option<String>,
}

struct ResolvedWorkCenterRates {
    work_center_id: String,
    work_center_name: Option<String>,
    setup_hourly_rate: Decimal,
    run_hourly_rate: Decimal,
    rate_source: &'static str,
}

fn is_open_sales_order_status(status: SalesOrderStatus) -> bool {
    matches!(
        status,
        SalesOrderStatus::Draft
            | SalesOrderStatus::Confirmed
            | SalesOrderStatus::InProduction
            | SalesOrderStatus::PartiallyShipped
    )
}

fn plant_mrp_lead_time_days(mrp: &PlantMrpSettings) -> u32 {
    let base = mrp
        .planned_delivery_days
        .or(mrp.in_house_production_days)
        .unwrap_or(0)
        .max(mrp.lead_time_days);
    if base > 0 {
        base.saturating_add(mrp.gr_processing_days)
    } else {
        mrp.gr_processing_days
    }
}

fn item_lead_time_days(item: &ItemRecord, preferred_plant: Option<&str>) -> u32 {
    if let Some(plant) = preferred_plant
        && let Some(mrp) = item.plant_mrp.get(plant)
    {
        return plant_mrp_lead_time_days(mrp);
    }
    item.plant_mrp
        .values()
        .map(plant_mrp_lead_time_days)
        .max()
        .unwrap_or(0)
}

fn bom_revision_rank(b: &BomRecord) -> (bool, Option<NaiveDate>, &str, &str) {
    (
        b.valid_to.is_none(),
        b.valid_from,
        b.revision.as_str(),
        b.id.as_str(),
    )
}

fn select_active_bom_for_eco<'a>(boms: &'a [BomRecord], eco: &EcoRecord) -> Option<&'a BomRecord> {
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

fn select_primary_bom_for_parent<'a>(
    boms: &[&'a BomRecord],
    preferred_rev: Option<&str>,
) -> Option<&'a BomRecord> {
    if let Some(rev) = preferred_rev
        && let Some(found) = boms
            .iter()
            .copied()
            .filter(|b| b.revision.as_str().eq_ignore_ascii_case(rev))
            .max_by(|a, b| bom_revision_rank(a).cmp(&bom_revision_rank(b)))
    {
        return Some(found);
    }
    boms.iter()
        .copied()
        .max_by(|a, b| bom_revision_rank(a).cmp(&bom_revision_rank(b)))
}

fn select_primary_routing_for_part<'a>(
    routings: &[&'a RoutingRecord],
    preferred_rev: Option<&str>,
) -> Option<&'a RoutingRecord> {
    if let Some(rev) = preferred_rev
        && let Some(found) = routings.iter().copied().find(|r| r.revision.as_str() == rev)
    {
        return Some(found);
    }
    routings
        .iter()
        .copied()
        .max_by(|a, b| a.revision.as_str().cmp(b.revision.as_str()).then(a.id.cmp(&b.id)))
}

fn collect_bom_descendants_recursive(
    part_id: &str,
    parent_multiplier: Decimal,
    primary_bom_by_parent: &BTreeMap<String, &BomRecord>,
    ancestors: &mut BTreeSet<String>,
    out: &mut BTreeMap<String, Decimal>,
    depth: usize,
) {
    if depth >= 12 {
        return;
    }
    let Some(bom) = primary_bom_by_parent.get(part_id) else {
        return;
    };
    let base = if bom.base_qty > Decimal::ZERO {
        bom.base_qty
    } else {
        Decimal::ONE
    };
    for line in &bom.lines {
        let comp = line.component_item_id.as_str().trim();
        if comp.is_empty() || ancestors.contains(comp) {
            continue;
        }
        let comp_qty = ((parent_multiplier * line.qty_per) / base).round_dp(6);
        *out.entry(comp.to_string()).or_insert(Decimal::ZERO) += comp_qty;
        ancestors.insert(comp.to_string());
        collect_bom_descendants_recursive(
            comp,
            comp_qty,
            primary_bom_by_parent,
            ancestors,
            out,
            depth + 1,
        );
        ancestors.remove(comp);
    }
}

fn collect_configured_bom_components(
    val: &Value,
    primary_bom_by_parent: &BTreeMap<String, &BomRecord>,
    out: &mut BTreeMap<String, Decimal>,
) {
    let entries = match val {
        Value::Array(arr) => Some(arr.as_slice()),
        Value::Object(map) => map.get("lines").and_then(Value::as_array).map(Vec::as_slice),
        _ => None,
    };
    let Some(items) = entries else {
        return;
    };
    for entry in items {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let comp = obj
            .get("component_item_id")
            .or_else(|| obj.get("part_id"))
            .or_else(|| obj.get("item_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(comp_id) = comp else {
            continue;
        };
        let qty = obj
            .get("qty_per")
            .or_else(|| obj.get("qty"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.trim().parse::<Decimal>().ok())
                    .or_else(|| v.as_i64().map(Decimal::from))
                    .or_else(|| v.as_f64().and_then(|f| Decimal::try_from(f).ok()))
            })
            .filter(|q| *q > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        *out.entry(comp_id.to_string()).or_insert(Decimal::ZERO) += qty;
        let mut ancestors = BTreeSet::new();
        ancestors.insert(comp_id.to_string());
        collect_bom_descendants_recursive(
            comp_id,
            qty,
            primary_bom_by_parent,
            &mut ancestors,
            out,
            0,
        );
    }
}

fn resolve_work_center_rates(
    wc_key: &str,
    work_centers: &[WorkCenterRecord],
) -> ResolvedWorkCenterRates {
    let trimmed = wc_key.trim();
    let default_rate = Decimal::from(DEFAULT_SHOP_LABOR_RATE_PER_HR);
    let matched = if trimmed.is_empty() {
        None
    } else {
        work_centers
            .iter()
            .find(|wc| wc.id == trimmed || wc.code == trimmed)
            .or_else(|| {
                work_centers.iter().find(|wc| {
                    wc.id.eq_ignore_ascii_case(trimmed) || wc.code.eq_ignore_ascii_case(trimmed)
                })
            })
    };

    if let Some(wc) = matched {
        let labor = wc.labor_rate_per_hr.max(Decimal::ZERO);
        let setup_labor = wc
            .setup_rate_per_hr
            .filter(|r| *r > Decimal::ZERO)
            .unwrap_or(labor);
        let overhead = wc.machine_overhead_rate_per_hr.max(Decimal::ZERO);
        let setup_total = setup_labor + overhead;
        let run_total = labor + overhead;
        if setup_total > Decimal::ZERO || run_total > Decimal::ZERO {
            return ResolvedWorkCenterRates {
                work_center_id: wc.id.clone(),
                work_center_name: Some(wc.name.clone()),
                setup_hourly_rate: if setup_total > Decimal::ZERO {
                    setup_total
                } else {
                    run_total
                },
                run_hourly_rate: if run_total > Decimal::ZERO {
                    run_total
                } else {
                    setup_total
                },
                rate_source: "work_center",
            };
        }
        return ResolvedWorkCenterRates {
            work_center_id: wc.id.clone(),
            work_center_name: Some(wc.name.clone()),
            setup_hourly_rate: default_rate,
            run_hourly_rate: default_rate,
            rate_source: "default_fallback_zero_wc_rate",
        };
    }

    ResolvedWorkCenterRates {
        work_center_id: if trimmed.is_empty() {
            "WC-UNSPECIFIED".to_string()
        } else {
            trimmed.to_string()
        },
        work_center_name: None,
        setup_hourly_rate: default_rate,
        run_hourly_rate: default_rate,
        rate_source: "default_fallback_missing_wc",
    }
}

fn load_explicit_eco_so_links(
    state: &V2State,
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> Result<BTreeMap<String, ExplicitEcoSoLink>, ApiV2Err> {
    let mut links: BTreeMap<String, ExplicitEcoSoLink> = BTreeMap::new();
    if let Some(ref header_so) = eco.sales_order_id {
        let trimmed = header_so.trim();
        if !trimmed.is_empty() {
            links.insert(
                trimmed.to_string(),
                ExplicitEcoSoLink {
                    reason: Some("Linked on ECO header".to_string()),
                    customer_notified: false,
                    linked_by: eco.drafted_by.clone(),
                    linked_by_name: eco
                        .drafted_by
                        .as_deref()
                        .map(|id| resolve_actor_display_name(state, id, None)),
                    linked_at: eco.created_at.clone(),
                },
            );
        }
    }

    let mut events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("eco".to_string()),
            aggregate_id: Some(eco.eco_id.clone()),
            event_type: Some("eco.sales_order_linked".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    events.sort_by(|a, b| a.seq.cmp(&b.seq).then(a.occurred_at.cmp(&b.occurred_at)));

    for ev in events {
        let Some(so_id) = ev
            .payload
            .get("sales_order_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let reason = ev
            .payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let customer_notified = ev
            .payload
            .get("customer_notified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let linked_by = ev
            .payload
            .get("linked_by")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| (!ev.actor_id.trim().is_empty()).then(|| ev.actor_id.clone()));
        let stored_name = ev
            .payload
            .get("linked_by_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let linked_by_name = linked_by
            .as_deref()
            .map(|id| resolve_actor_display_name(state, id, stored_name))
            .or_else(|| stored_name.map(ToOwned::to_owned));
        let linked_at = ev
            .payload
            .get("linked_at")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| Some(ev.occurred_at.to_rfc3339()));

        links.insert(
            so_id.to_string(),
            ExplicitEcoSoLink {
                reason,
                customer_notified,
                linked_by,
                linked_by_name,
                linked_at,
            },
        );
    }

    Ok(links)
}

pub(crate) fn compute_special_order_eco_impact(
    state: &V2State,
    db: &TenantDb,
    company: &CompanyCode,
    eco: &EcoRecord,
) -> Result<Value, ApiV2Err> {
    let all_items = list_all_master_cad::<ItemRecord>(db, company)?;
    let all_boms = list_all_master_cad::<BomRecord>(db, company)?;
    let all_routings = list_all_master_cad::<RoutingRecord>(db, company)?;
    let all_work_centers = list_all_master_cad::<WorkCenterRecord>(db, company)?;
    let all_sales_orders = list_all_master_cad::<SalesOrderRecord>(db, company)?;
    let all_customers = list_all_master_cad::<CustomerRecord>(db, company)?;
    let all_work_orders = list_all_master_cad::<WorkOrderRecord>(db, company)?;
    let stock_ledger = StockLedger::project(db, company).map_err(map_erp_err_v2)?;
    let explicit_links = load_explicit_eco_so_links(state, db, company, eco)?;

    let item_by_id: BTreeMap<&str, &ItemRecord> =
        all_items.iter().map(|i| (i.id.as_str(), i)).collect();
    let customer_by_id: BTreeMap<&str, &CustomerRecord> =
        all_customers.iter().map(|c| (c.id.as_str(), c)).collect();

    let mut boms_by_parent_all: BTreeMap<String, Vec<&BomRecord>> = BTreeMap::new();
    for b in &all_boms {
        boms_by_parent_all
            .entry(b.parent_item_id.as_str().to_string())
            .or_default()
            .push(b);
    }
    let mut primary_bom_by_parent: BTreeMap<String, &BomRecord> = BTreeMap::new();
    for (parent_id, list) in &boms_by_parent_all {
        let pref_rev = if parent_id == eco.part_id.as_str() {
            Some(eco.from_rev.as_str())
        } else {
            None
        };
        if let Some(primary) = select_primary_bom_for_parent(list, pref_rev) {
            primary_bom_by_parent.insert(parent_id.clone(), primary);
        }
    }

    let mut affected_part_ids: BTreeSet<String> = BTreeSet::new();
    affected_part_ids.insert(eco.part_id.as_str().to_string());
    for ch in &eco.bom_changes {
        let p = ch.part_id.as_str().trim();
        if !p.is_empty() {
            affected_part_ids.insert(p.to_string());
        }
        if let Some(ref repl) = ch.replacement_part_id {
            let r = repl.as_str().trim();
            if !r.is_empty() {
                affected_part_ids.insert(r.to_string());
            }
        }
    }

    // Current BOM quantities for eco.part_id (per 1 unit of parent assembly).
    let mut current_bom_qty_by_comp: BTreeMap<String, Decimal> = BTreeMap::new();
    if let Some(parent_bom) = primary_bom_by_parent.get(eco.part_id.as_str()) {
        let base = if parent_bom.base_qty > Decimal::ZERO {
            parent_bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &parent_bom.lines {
            let per_unit = (line.qty_per / base).round_dp(6);
            *current_bom_qty_by_comp
                .entry(line.component_item_id.as_str().to_string())
                .or_insert(Decimal::ZERO) += per_unit;
        }
    }

    // 1. Material Cost Delta (per unit) + incremental procurement requirements.
    let mut material_changes: Vec<Value> = Vec::new();
    let mut material_delta_per_unit_exact = Decimal::ZERO;
    let mut extra_qty_per_unit_by_part: BTreeMap<String, Decimal> = BTreeMap::new();

    for ch in &eco.bom_changes {
        let comp_id = ch.part_id.as_str().trim();
        let action_norm = match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => "add",
            "remove" => "remove",
            "replace_part" | "replace" => "replace",
            "change_qty" | "update_qty" => "change_qty",
            _ => continue,
        };
        let comp_cost = item_by_id
            .get(comp_id)
            .map(|i| i.standard_unit_cost_6dp)
            .unwrap_or(Decimal::ZERO);

        match action_norm {
            "add" => {
                let qty_delta = ch.qty_per.unwrap_or(Decimal::ONE);
                let cost_delta = (qty_delta * comp_cost).round_dp(6);
                let lead_time = item_by_id
                    .get(comp_id)
                    .map(|i| item_lead_time_days(i, None))
                    .unwrap_or(0);
                let avail_stock = stock_ledger.part_summary(&PartId::new(comp_id)).available;
                material_delta_per_unit_exact += cost_delta;
                if qty_delta > Decimal::ZERO {
                    *extra_qty_per_unit_by_part
                        .entry(comp_id.to_string())
                        .or_insert(Decimal::ZERO) += qty_delta;
                }
                material_changes.push(json!({
                    "action": "add",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "old_qty": "0",
                    "new_qty": qty_delta.normalize().to_string(),
                    "qty_delta": qty_delta.normalize().to_string(),
                    "unit_cost": fmt_money_2dp(comp_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": lead_time,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            "remove" => {
                let old_qty = ch
                    .qty_per
                    .or_else(|| current_bom_qty_by_comp.get(comp_id).copied())
                    .unwrap_or(Decimal::ONE);
                let qty_delta = -old_qty;
                let cost_delta = (qty_delta * comp_cost).round_dp(6);
                let avail_stock = stock_ledger.part_summary(&PartId::new(comp_id)).available;
                material_delta_per_unit_exact += cost_delta;
                material_changes.push(json!({
                    "action": "remove",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "old_qty": old_qty.normalize().to_string(),
                    "new_qty": "0",
                    "qty_delta": qty_delta.normalize().to_string(),
                    "unit_cost": fmt_money_2dp(comp_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": 0u32,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            "replace" => {
                let repl_id = ch
                    .replacement_part_id
                    .as_ref()
                    .map(|p| p.as_str().trim())
                    .unwrap_or("");
                let old_qty = current_bom_qty_by_comp
                    .get(comp_id)
                    .copied()
                    .or(ch.qty_per)
                    .unwrap_or(Decimal::ONE);
                let new_qty = ch.qty_per.unwrap_or(old_qty);
                let qty_delta = new_qty - old_qty;
                let new_cost = item_by_id
                    .get(repl_id)
                    .map(|i| i.standard_unit_cost_6dp)
                    .unwrap_or(Decimal::ZERO);
                let cost_delta = (new_qty * new_cost - old_qty * comp_cost).round_dp(6);
                let lead_time = item_by_id
                    .get(repl_id)
                    .map(|i| item_lead_time_days(i, None))
                    .unwrap_or(0);
                let avail_stock = if repl_id.is_empty() {
                    Decimal::ZERO
                } else {
                    stock_ledger.part_summary(&PartId::new(repl_id)).available
                };
                material_delta_per_unit_exact += cost_delta;
                if !repl_id.is_empty() && new_qty > Decimal::ZERO {
                    *extra_qty_per_unit_by_part
                        .entry(repl_id.to_string())
                        .or_insert(Decimal::ZERO) += new_qty;
                }
                material_changes.push(json!({
                    "action": "replace",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "replaced_by_part_id": (!repl_id.is_empty()).then_some(repl_id),
                    "old_qty": old_qty.normalize().to_string(),
                    "new_qty": new_qty.normalize().to_string(),
                    "qty_delta": qty_delta.normalize().to_string(),
                    "old_unit_cost": fmt_money_2dp(comp_cost),
                    "unit_cost": fmt_money_2dp(new_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": lead_time,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            "change_qty" => {
                let old_qty = current_bom_qty_by_comp
                    .get(comp_id)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                let new_qty = ch.qty_per.unwrap_or(old_qty);
                let qty_delta = new_qty - old_qty;
                let cost_delta = (qty_delta * comp_cost).round_dp(6);
                let lead_time = if qty_delta > Decimal::ZERO {
                    item_by_id
                        .get(comp_id)
                        .map(|i| item_lead_time_days(i, None))
                        .unwrap_or(0)
                } else {
                    0
                };
                let avail_stock = stock_ledger.part_summary(&PartId::new(comp_id)).available;
                material_delta_per_unit_exact += cost_delta;
                if qty_delta > Decimal::ZERO {
                    *extra_qty_per_unit_by_part
                        .entry(comp_id.to_string())
                        .or_insert(Decimal::ZERO) += qty_delta;
                }
                material_changes.push(json!({
                    "action": "change_qty",
                    "parent_part_id": eco.part_id.as_str(),
                    "component_part_id": comp_id,
                    "old_qty": old_qty.normalize().to_string(),
                    "new_qty": new_qty.normalize().to_string(),
                    "qty_delta": qty_delta.normalize().to_string(),
                    "unit_cost": fmt_money_2dp(comp_cost),
                    "cost_delta_per_unit": fmt_money_2dp(cost_delta),
                    "lead_time_days": lead_time,
                    "available_unrestricted_stock": avail_stock.normalize().to_string(),
                    "note": ch.note,
                }));
            }
            _ => {}
        }
    }

    // 2. Routing Labor & Setup Cost Delta against WorkCenterRecord rates.
    let part_routings: Vec<&RoutingRecord> = all_routings
        .iter()
        .filter(|r| r.item_id == eco.part_id)
        .collect();
    let existing_ops_by_seq: BTreeMap<u32, &RoutingOpRecord> =
        select_primary_routing_for_part(&part_routings, Some(eco.from_rev.as_str()))
            .map(|r| r.ops.iter().map(|op| (op.op_seq, op)).collect())
            .unwrap_or_default();

    let mut routing_changes: Vec<Value> = Vec::new();
    let mut setup_minutes_delta = Decimal::ZERO;
    let mut run_minutes_delta_per_unit = Decimal::ZERO;
    let mut setup_cost_delta_per_batch_exact = Decimal::ZERO;
    let mut labor_cost_delta_per_unit_exact = Decimal::ZERO;

    for ch in &eco.routing_changes {
        let action_norm = match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => "add",
            "update" | "modify" => "update",
            "remove" | "delete" => "remove",
            _ => continue,
        };
        let existing_op = existing_ops_by_seq.get(&ch.seq).copied();
        let before_wc_key = existing_op
            .map(|o| o.work_center_id.as_str())
            .or(ch.work_center.as_deref())
            .unwrap_or("");
        let after_wc_key = ch
            .work_center
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| existing_op.map(|o| o.work_center_id.as_str()))
            .unwrap_or("");

        let before_wc = resolve_work_center_rates(before_wc_key, &all_work_centers);
        let after_wc = resolve_work_center_rates(after_wc_key, &all_work_centers);

        let (before_setup_min, before_run_min, after_setup_min, after_run_min) = match action_norm {
            "add" => {
                let bs = existing_op.map(|o| o.setup_minutes).unwrap_or(Decimal::ZERO);
                let br = existing_op
                    .map(|o| o.run_minutes_per_unit)
                    .unwrap_or(Decimal::ZERO);
                let as_m = ch.setup_min.unwrap_or(bs);
                let ar_m = ch.run_min_per_unit.unwrap_or(br);
                (bs, br, as_m, ar_m)
            }
            "update" => {
                let bs = existing_op.map(|o| o.setup_minutes).unwrap_or(Decimal::ZERO);
                let br = existing_op
                    .map(|o| o.run_minutes_per_unit)
                    .unwrap_or(Decimal::ZERO);
                let as_m = ch.setup_min.unwrap_or(bs);
                let ar_m = ch.run_min_per_unit.unwrap_or(br);
                (bs, br, as_m, ar_m)
            }
            "remove" => {
                let bs = existing_op
                    .map(|o| o.setup_minutes)
                    .or(ch.setup_min)
                    .unwrap_or(Decimal::ZERO);
                let br = existing_op
                    .map(|o| o.run_minutes_per_unit)
                    .or(ch.run_min_per_unit)
                    .unwrap_or(Decimal::ZERO);
                (bs, br, Decimal::ZERO, Decimal::ZERO)
            }
            _ => continue,
        };

        let before_setup_cost =
            ((before_setup_min * before_wc.setup_hourly_rate) / Decimal::from(60)).round_dp(6);
        let after_setup_cost =
            ((after_setup_min * after_wc.setup_hourly_rate) / Decimal::from(60)).round_dp(6);
        let before_run_cost =
            ((before_run_min * before_wc.run_hourly_rate) / Decimal::from(60)).round_dp(6);
        let after_run_cost =
            ((after_run_min * after_wc.run_hourly_rate) / Decimal::from(60)).round_dp(6);

        let op_setup_min_delta = after_setup_min - before_setup_min;
        let op_run_min_delta = after_run_min - before_run_min;
        let op_setup_cost_delta = (after_setup_cost - before_setup_cost).round_dp(6);
        let op_labor_cost_delta = (after_run_cost - before_run_cost).round_dp(6);

        setup_minutes_delta += op_setup_min_delta;
        run_minutes_delta_per_unit += op_run_min_delta;
        setup_cost_delta_per_batch_exact += op_setup_cost_delta;
        labor_cost_delta_per_unit_exact += op_labor_cost_delta;

        let display_wc = if action_norm == "remove" {
            &before_wc
        } else {
            &after_wc
        };
        let resolved_op_name = ch
            .op_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| existing_op.map(|o| o.name.clone()))
            .unwrap_or_else(|| format!("Operation {}", ch.seq));

        routing_changes.push(json!({
            "action": action_norm,
            "part_id": eco.part_id.as_str(),
            "seq": ch.seq,
            "op_name": resolved_op_name,
            "work_center_id": display_wc.work_center_id,
            "work_center_name": display_wc.work_center_name,
            "rate_source": display_wc.rate_source,
            "setup_hourly_rate": fmt_money_2dp(display_wc.setup_hourly_rate),
            "run_hourly_rate": fmt_money_2dp(display_wc.run_hourly_rate),
            "before_setup_min": before_setup_min.normalize().to_string(),
            "after_setup_min": after_setup_min.normalize().to_string(),
            "setup_minutes_delta": op_setup_min_delta.normalize().to_string(),
            "before_run_min_per_unit": before_run_min.normalize().to_string(),
            "after_run_min_per_unit": after_run_min.normalize().to_string(),
            "run_minutes_delta_per_unit": op_run_min_delta.normalize().to_string(),
            "setup_cost_delta_per_batch": fmt_money_2dp(op_setup_cost_delta),
            "labor_cost_delta_per_unit": fmt_money_2dp(op_labor_cost_delta),
            "note": ch.note,
        }));
    }

    // Map linked MTO WorkOrders by sales_order_id for special-order classification.
    let mut linked_wos_by_so: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for wo in &all_work_orders {
        if let Some(ref so_id) = wo.sales_order_id {
            let trimmed = so_id.trim();
            if !trimmed.is_empty() {
                linked_wos_by_so
                    .entry(trimmed.to_string())
                    .or_default()
                    .push(wo.id.clone());
            }
        }
    }

    // 3. Discover impacted Sales Orders (explicitly linked OR auto-matched via BOM/item/configured SKU).
    struct CandidateSo<'a> {
        so: &'a SalesOrderRecord,
        explicit_link: Option<&'a ExplicitEcoSoLink>,
        impacted_qty: Decimal,
        original_promised_date: Option<NaiveDate>,
    }

    let mut candidates: Vec<CandidateSo<'_>> = Vec::new();
    for so in &all_sales_orders {
        let explicit_link = explicit_links.get(&so.id);
        let is_explicit = explicit_link.is_some();

        if is_explicit {
            if matches!(so.status, SalesOrderStatus::Closed | SalesOrderStatus::Cancelled) {
                continue;
            }
        } else if !is_open_sales_order_status(so.status) {
            continue;
        }

        let mut matched_qty = Decimal::ZERO;
        let mut matched_any_line = false;
        let mut earliest_matched_line_date: Option<NaiveDate> = None;

        for line in &so.lines {
            let open_line_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            let sku_matches_eco_part = line
                .configured_sku
                .as_deref()
                .is_some_and(|s| s.trim() == eco.part_id.as_str());
            let direct_eco_match = line.item_id == eco.part_id || sku_matches_eco_part;

            let line_contribution = if direct_eco_match {
                matched_any_line = true;
                open_line_qty
            } else {
                let mut descendants: BTreeMap<String, Decimal> = BTreeMap::new();
                let mut ancestors = BTreeSet::new();
                ancestors.insert(line.item_id.as_str().to_string());
                collect_bom_descendants_recursive(
                    line.item_id.as_str(),
                    Decimal::ONE,
                    &primary_bom_by_parent,
                    &mut ancestors,
                    &mut descendants,
                    0,
                );
                if let Some(ref cfg_sku) = line.configured_sku {
                    let s = cfg_sku.trim();
                    if !s.is_empty() && s != line.item_id.as_str() {
                        let mut sku_anc = BTreeSet::new();
                        sku_anc.insert(s.to_string());
                        collect_bom_descendants_recursive(
                            s,
                            Decimal::ONE,
                            &primary_bom_by_parent,
                            &mut sku_anc,
                            &mut descendants,
                            0,
                        );
                    }
                }
                if let Some(ref cfg_bom) = line.configured_bom_json {
                    collect_configured_bom_components(
                        cfg_bom,
                        &primary_bom_by_parent,
                        &mut descendants,
                    );
                }

                if let Some(&eco_part_mult) = descendants.get(eco.part_id.as_str())
                    && eco_part_mult > Decimal::ZERO
                {
                    matched_any_line = true;
                    (open_line_qty * eco_part_mult).round_dp(6)
                } else if affected_part_ids.contains(line.item_id.as_str())
                    || line
                        .configured_sku
                        .as_deref()
                        .is_some_and(|s| affected_part_ids.contains(s.trim()))
                    || descendants.keys().any(|k| affected_part_ids.contains(k))
                {
                    matched_any_line = true;
                    open_line_qty
                } else {
                    Decimal::ZERO
                }
            };

            if line_contribution > Decimal::ZERO {
                matched_qty += line_contribution;
                if let Some(ld) = line.requested_date {
                    earliest_matched_line_date = Some(match earliest_matched_line_date {
                        Some(cur) => cur.min(ld),
                        None => ld,
                    });
                }
            }
        }

        let impacted_qty = if is_explicit {
            if matched_qty > Decimal::ZERO {
                matched_qty
            } else {
                let open_total: Decimal = so
                    .lines
                    .iter()
                    .map(|l| (l.qty_ordered - l.qty_shipped).max(Decimal::ZERO))
                    .sum();
                if open_total > Decimal::ZERO {
                    open_total
                } else {
                    let ordered_total: Decimal = so.lines.iter().map(|l| l.qty_ordered).sum();
                    if ordered_total > Decimal::ZERO {
                        ordered_total
                    } else {
                        Decimal::ONE
                    }
                }
            }
        } else if matched_any_line && matched_qty > Decimal::ZERO {
            matched_qty
        } else {
            continue;
        };

        let original_promised_date = so.requested_date.or(earliest_matched_line_date).or_else(|| {
            so.lines
                .iter()
                .filter_map(|l| l.requested_date)
                .min()
        });

        candidates.push(CandidateSo {
            so,
            explicit_link,
            impacted_qty,
            original_promised_date,
        });
    }

    // Deterministic ATP/FIFO order by promised ship date, then SO ID.
    candidates.sort_by(|a, b| {
        a.original_promised_date
            .cmp(&b.original_promised_date)
            .then(a.so.id.cmp(&b.so.id))
    });

    // Track remaining unrestricted stock across impacted SOs for material shortage/slip checks.
    let mut remaining_unrestricted_by_part: BTreeMap<String, Decimal> = extra_qty_per_unit_by_part
        .keys()
        .map(|part_id| {
            let avail = stock_ledger.part_summary(&PartId::new(part_id)).available;
            (part_id.clone(), avail)
        })
        .collect();

    let mut impacted_sales_orders: Vec<Value> = Vec::with_capacity(candidates.len());
    let mut total_cost_delta_across_orders = Decimal::ZERO;
    let mut total_margin_delta_across_orders = Decimal::ZERO;
    let mut max_delivery_slip_days: u32 = 0;
    let mut max_material_lead_time_days: u32 = 0;
    let mut max_routing_schedule_days: u32 = 0;
    let mut total_special_orders: usize = 0;

    for cand in candidates {
        let so = cand.so;
        let impacted_qty = cand.impacted_qty;
        let order_total: Decimal = so
            .lines
            .iter()
            .map(|l| (l.qty_ordered * l.unit_price).round_dp(2))
            .sum();

        let material_ext = (material_delta_per_unit_exact * impacted_qty).round_dp(2);
        let labor_ext = (labor_cost_delta_per_unit_exact * impacted_qty).round_dp(2);
        let setup_ext = setup_cost_delta_per_batch_exact.round_dp(2);
        let total_cost_delta = (material_ext + labor_ext + setup_ext).round_dp(2);
        let margin_delta = (-total_cost_delta).round_dp(2);

        // Per-SO material lead-time slip check against live unrestricted stock.
        let mut so_material_lead_time_days: u32 = 0;
        let mut short_components: Vec<Value> = Vec::new();
        for (part_id, extra_per_unit) in &extra_qty_per_unit_by_part {
            let req_qty = (*extra_per_unit * impacted_qty).max(Decimal::ZERO);
            if req_qty <= Decimal::ZERO {
                continue;
            }
            let avail = remaining_unrestricted_by_part
                .get(part_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            if avail >= req_qty {
                remaining_unrestricted_by_part.insert(part_id.clone(), avail - req_qty);
            } else {
                let shortage = (req_qty - avail).max(Decimal::ZERO);
                remaining_unrestricted_by_part.insert(part_id.clone(), Decimal::ZERO);
                let lt = item_by_id
                    .get(part_id.as_str())
                    .map(|i| item_lead_time_days(i, Some(so.plant_id.as_str())))
                    .unwrap_or(0);
                so_material_lead_time_days = so_material_lead_time_days.max(lt);
                short_components.push(json!({
                    "part_id": part_id,
                    "required_qty": req_qty.normalize().to_string(),
                    "available_unrestricted": avail.normalize().to_string(),
                    "shortage_qty": shortage.normalize().to_string(),
                    "lead_time_days": lt,
                }));
            }
        }

        // Per-SO routing schedule slip: ceil((max(0, setup_delta) + max(0, run_delta * qty)) / 480).
        let added_setup_min = setup_minutes_delta.max(Decimal::ZERO);
        let added_run_min = (run_minutes_delta_per_unit * impacted_qty).max(Decimal::ZERO);
        let added_shop_min = added_setup_min + added_run_min;
        let so_routing_schedule_days = if added_shop_min > Decimal::ZERO {
            (added_shop_min / Decimal::from(SHIFT_MINUTES_PER_DAY))
                .ceil()
                .to_u32()
                .unwrap_or(0)
        } else {
            0
        };

        let (delivery_slip_days, slip_rule) =
            if so_material_lead_time_days > 0 && so_routing_schedule_days > 0 {
                (
                    so_material_lead_time_days.saturating_add(so_routing_schedule_days),
                    "sequential_material_then_routing",
                )
            } else if so_material_lead_time_days > 0 {
                (so_material_lead_time_days, "material_lead_time_only")
            } else if so_routing_schedule_days > 0 {
                (so_routing_schedule_days, "routing_capacity_only")
            } else {
                (0, "no_schedule_slip")
            };

        let revised_projected_ship_date = cand
            .original_promised_date
            .map(|d| (d + Duration::days(i64::from(delivery_slip_days))).to_string());

        let linked_wos = linked_wos_by_so.get(&so.id).cloned().unwrap_or_default();
        let link_source = if cand.explicit_link.is_some() {
            "explicit"
        } else {
            "auto_bom_match"
        };
        let is_special_order = cand.explicit_link.is_some()
            || so.lines.iter().any(|l| {
                l.is_configured_mto
                    || l.configured_sku.is_some()
                    || l.configuration_json.is_some()
            })
            || !linked_wos.is_empty();
        if is_special_order {
            total_special_orders += 1;
        }

        let customer_name = customer_by_id
            .get(so.customer_id.as_str())
            .map(|c| c.name.clone())
            .or_else(|| so.partners.as_ref().and_then(|p| p.sold_to.clone()))
            .unwrap_or_else(|| so.customer_id.as_str().to_string());
        let customer_notified = cand
            .explicit_link
            .is_some_and(|l| l.customer_notified);

        total_cost_delta_across_orders += total_cost_delta;
        total_margin_delta_across_orders += margin_delta;
        max_delivery_slip_days = max_delivery_slip_days.max(delivery_slip_days);
        max_material_lead_time_days = max_material_lead_time_days.max(so_material_lead_time_days);
        max_routing_schedule_days = max_routing_schedule_days.max(so_routing_schedule_days);

        impacted_sales_orders.push(json!({
            "sales_order_id": so.id,
            "customer_id": so.customer_id.as_str(),
            "customer_name": customer_name,
            "customer_po_number": so.customer_po,
            "status": so.status.as_str(),
            "link_source": link_source,
            "is_special_order": is_special_order,
            "impacted_qty": impacted_qty.normalize().to_string(),
            "order_total": fmt_money_2dp(order_total),
            "material_cost_delta_extended": fmt_money_2dp(material_ext),
            "labor_cost_delta_extended": fmt_money_2dp(labor_ext),
            "setup_cost_delta": fmt_money_2dp(setup_ext),
            "total_cost_delta": fmt_money_2dp(total_cost_delta),
            "margin_delta": fmt_money_2dp(margin_delta),
            "original_promised_date": cand.original_promised_date.map(|d| d.to_string()),
            "delivery_slip_days": delivery_slip_days,
            "revised_projected_ship_date": revised_projected_ship_date,
            "customer_notified": customer_notified,
            "linked_work_order_ids": linked_wos,
            "linked_reason": cand.explicit_link.and_then(|l| l.reason.clone()),
            "linked_by": cand.explicit_link.and_then(|l| l.linked_by.clone()),
            "linked_by_name": cand.explicit_link.and_then(|l| l.linked_by_name.clone()),
            "linked_at": cand.explicit_link.and_then(|l| l.linked_at.clone()),
            "slip_breakdown": {
                "material_lead_time_delta_days": so_material_lead_time_days,
                "routing_schedule_delta_days": so_routing_schedule_days,
                "slip_rule": slip_rule,
                "shift_minutes_per_day": SHIFT_MINUTES_PER_DAY,
                "short_components": short_components,
            },
        }));
    }

    // 1-unit engineering baseline when no open SOs are impacted yet.
    let (agg_material_lt_days, agg_routing_days, estimated_slip_days, agg_slip_rule) =
        if !impacted_sales_orders.is_empty() {
            let rule = if max_material_lead_time_days > 0 && max_routing_schedule_days > 0 {
                "sequential_material_then_routing"
            } else if max_material_lead_time_days > 0 {
                "material_lead_time_only"
            } else if max_routing_schedule_days > 0 {
                "routing_capacity_only"
            } else {
                "no_schedule_slip"
            };
            (
                max_material_lead_time_days,
                max_routing_schedule_days,
                max_delivery_slip_days,
                rule,
            )
        } else {
            let mut base_mat_lt: u32 = 0;
            for (part_id, extra_per_unit) in &extra_qty_per_unit_by_part {
                if *extra_per_unit <= Decimal::ZERO {
                    continue;
                }
                let avail = stock_ledger.part_summary(&PartId::new(part_id)).available;
                if avail < *extra_per_unit {
                    let lt = item_by_id
                        .get(part_id.as_str())
                        .map(|i| item_lead_time_days(i, None))
                        .unwrap_or(0);
                    base_mat_lt = base_mat_lt.max(lt);
                }
            }
            let base_shop_min = setup_minutes_delta.max(Decimal::ZERO)
                + run_minutes_delta_per_unit.max(Decimal::ZERO);
            let base_routing_days = if base_shop_min > Decimal::ZERO {
                (base_shop_min / Decimal::from(SHIFT_MINUTES_PER_DAY))
                    .ceil()
                    .to_u32()
                    .unwrap_or(0)
            } else {
                0
            };
            let (est, rule) = if base_mat_lt > 0 && base_routing_days > 0 {
                (
                    base_mat_lt.saturating_add(base_routing_days),
                    "sequential_material_then_routing",
                )
            } else if base_mat_lt > 0 {
                (base_mat_lt, "material_lead_time_only")
            } else if base_routing_days > 0 {
                (base_routing_days, "routing_capacity_only")
            } else {
                (0, "no_schedule_slip")
            };
            (base_mat_lt, base_routing_days, est, rule)
        };

    Ok(json!({
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "part_id": eco.part_id.as_str(),
        "from_rev": eco.from_rev.as_str(),
        "to_rev": eco.to_rev.as_str(),
        "affected_part_ids": affected_part_ids.into_iter().collect::<Vec<_>>(),
        "material_cost_delta_per_unit": fmt_money_2dp(material_delta_per_unit_exact),
        "labor_cost_delta_per_unit": fmt_money_2dp(labor_cost_delta_per_unit_exact),
        "setup_cost_delta_per_batch": fmt_money_2dp(setup_cost_delta_per_batch_exact),
        "setup_minutes_delta": setup_minutes_delta.normalize().to_string(),
        "run_minutes_delta_per_unit": run_minutes_delta_per_unit.normalize().to_string(),
        "material_lead_time_delta_days": agg_material_lt_days,
        "routing_schedule_delta_days": agg_routing_days,
        "estimated_slip_days": estimated_slip_days,
        "slip_breakdown": {
            "material_lead_time_delta_days": agg_material_lt_days,
            "routing_schedule_delta_days": agg_routing_days,
            "estimated_slip_days": estimated_slip_days,
            "shift_minutes_per_day": SHIFT_MINUTES_PER_DAY,
            "slip_rule": agg_slip_rule,
        },
        "total_impacted_sales_orders": impacted_sales_orders.len(),
        "total_special_orders": total_special_orders,
        "total_cost_delta_across_orders": fmt_money_2dp(total_cost_delta_across_orders),
        "total_margin_delta_across_orders": fmt_money_2dp(total_margin_delta_across_orders),
        "max_delivery_slip_days": max_delivery_slip_days,
        "material_changes": material_changes,
        "routing_changes": routing_changes,
        "impacted_sales_orders": impacted_sales_orders,
    }))
}

async fn post_ecm_eco_link_sales_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company_hint = query
        .company
        .clone()
        .or_else(|| peek_company_from_body(&body));
    let mut company = resolve_company_code(&db, &principal, company_hint.as_deref())?;
    enforce_eco_so_link_write(&principal, &company)?;

    let req: LinkEcoSalesOrderBody = parse_json_body(&body)?;
    if let Some(ref body_co) = req.company {
        company = resolve_company_code(&db, &principal, Some(body_co.as_str()))?;
        enforce_eco_so_link_write(&principal, &company)?;
    }

    let sales_order_id = req.sales_order_id.trim();
    if sales_order_id.is_empty() {
        return Err(ApiV2Err::validation("sales_order_id must not be empty"));
    }

    let eco = find_company_eco(&db, &company, &eco_id)?;
    let so = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, sales_order_id))
        .map_err(map_erp_err_v2)?
        .filter(|s| s.data.company == company)
        .map(|s| s.data)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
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
        resolve_actor_display_name(&state, &principal.user_id, Some(&principal.display_name));
    let linked_at = Utc::now().to_rfc3339();

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco.eco_id,
        "eco.sales_order_linked",
        json!({
            "eco_id": eco.eco_id,
            "sales_order_id": so.id,
            "customer_id": so.customer_id.as_str(),
            "reason": reason,
            "customer_notified": customer_notified,
            "linked_by": principal.user_id,
            "linked_by_name": linked_by_name,
            "linked_at": linked_at,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.sales_order_linked",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "sales_order_id": so.id,
            "customer_notified": customer_notified,
            "actor": principal.user_id,
            "actor_name": linked_by_name,
        }),
    );

    let special_order_impact = compute_special_order_eco_impact(&state, &db, &company, &eco)?;

    ok_v2(json!({
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "sales_order_id": so.id,
        "customer_id": so.customer_id.as_str(),
        "reason": reason,
        "customer_notified": customer_notified,
        "linked_by": principal.user_id,
        "linked_by_name": linked_by_name,
        "linked_at": linked_at,
        "special_order_impact": special_order_impact,
    }))
}

async fn get_ecm_eco_special_order_impact(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let eco = find_company_eco(&db, &company, &eco_id)?;
    let impact = compute_special_order_eco_impact(&state, &db, &company, &eco)?;
    ok_v2(impact)
}

async fn patch_ecm_eco(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_write_role_before_parse(&principal, Permission::WriteDraft)?;
    let req: PatchEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let mut eco = find_company_eco(&db, &company, &eco_id)?;
    let status_lower = eco.status.trim().to_ascii_lowercase();
    if status_lower == "implemented" {
        return Err(ApiV2Err::conflict("Implemented ECOs are immutable"));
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
        return Err(ApiV2Err::conflict(format!(
            "ECO cannot be modified while in status '{}'; request changes first to edit substantive fields",
            eco.status
        )));
    }

    if let Some(ref pid) = req.part_id {
        let trimmed = pid.trim();
        if trimmed.is_empty() {
            return Err(ApiV2Err::validation("part_id must not be empty"));
        }
        eco.part_id = PartId::new(trimmed);
    }

    if let Some(ref title) = req.title {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(ApiV2Err::validation("title must not be empty"));
        }
        eco.title = trimmed.to_string();
    }
    if let Some(ref reason) = req.reason {
        let trimmed = reason.trim();
        eco.reason = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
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
    if (req.after_file_id.is_some()
        || req.before_file_id.is_some()
        || req.from_rev.is_some()
        || req.to_rev.is_some())
        && eco.after_file_id.is_some()
    {
        validate_eco_after_file_id(
            &db,
            &company,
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

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let superseded_signoffs = if touches_substantive {
        supersede_approved_signoffs(&db, &company, &eco_id)?
    } else {
        0
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.updated",
        serde_json::to_value(&eco)
            .map_err(|e| ApiV2Err::internal(format!("serializing eco.updated: {e}")))?,
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    if eco.workflow_id != prev_workflow_id
        && eco.workflow_id.is_some()
        && let Some(wf) = resolve_live_workflow_for_eco(&db, &company, &eco, false)?
    {
        let _ = capture_eco_workflow_snapshot(&db, &company, &principal.actor.id, &eco_id, &wf)?;
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.updated",
            "company": company.as_str(),
            "eco_id": eco_id,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "eco": eco,
        "superseded_signoffs": superseded_signoffs,
    }))
}

async fn post_ecm_eco_submit(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_write_role_before_parse(&principal, Permission::WriteDraft)?;
    let req: SubmitEcoBody = if body.is_empty() {
        SubmitEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let mut eco = find_company_eco(&db, &company, &eco_id)?;
    let current_lower = eco.status.to_ascii_lowercase();
    if !matches!(current_lower.as_str(), "draft" | "changes_requested") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' cannot be submitted from status '{}'; only draft or changes_requested ECOs can be submitted",
            eco.status
        )));
    }

    let prev_wf_id = eco.workflow_id.clone();
    if let Some(wf_override) = req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        eco.workflow_id = Some(wf_override.to_string());
    }

    let workflow = resolve_active_workflow_for_eco(&db, &company, &eco, true)?;
    if let Some(ref wf) = workflow {
        eco.workflow_id = Some(wf.workflow_id.clone());
        if eco.lane.is_none() {
            eco.lane = Some(wf.lane.clone());
        }
        let existing_snap = load_eco_workflow_snapshot(&db, &company, &eco_id)?;
        let need_snapshot = existing_snap
            .as_ref()
            .is_none_or(|s| s.workflow_id != wf.workflow_id || prev_wf_id.as_deref() != Some(wf.workflow_id.as_str()));
        if need_snapshot {
            let _ = capture_eco_workflow_snapshot(&db, &company, &principal.actor.id, &eco_id, wf)?;
        }
    }

    let existing_checklist = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    enforce_checklist_linked_fit_rule_gates(
        &db,
        &company,
        &eco,
        workflow.as_ref(),
        &existing_checklist,
    )?;

    eco.status = "in_review".to_string();
    eco.changes_requested_note = None;

    // Submitting into review invalidates any stale prior approvals while retaining history as superseded.
    let superseded_signoffs = supersede_approved_signoffs(&db, &company, &eco_id)?;

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    // Initialize checklist items from workflow template if none exist yet.
    if existing_checklist.is_empty()
        && let Some(ref wf) = workflow
    {
        for (idx, tmpl) in parse_workflow_checklist_templates(wf).into_iter().enumerate() {
            let item = EcoChecklistItemRow {
                id: format!("CHK-{eco_id}-{:02}", idx + 1),
                eco_id: eco_id.clone(),
                company: company.clone(),
                label: tmpl.label,
                required: tmpl.required,
                completed: false,
                completed_by: None,
                completed_at: None,
                linked_rule_id: tmpl.linked_rule_id,
            };
            db.upsert_eco_checklist_item(&item)
                .map_err(map_erp_err_v2)?;
        }
    }
    let checklist = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.submitted",
        json!({
            "eco_id": eco_id,
            "workflow_id": eco.workflow_id,
            "submitted_by": principal.user_id,
            "note": req.note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.submitted",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "workflow_id": eco.workflow_id,
            "actor": principal.user_id,
        }),
    );

    let member_names = build_member_display_name_map(&state, &tenant);
    let serialized_checklist: Vec<Value> = checklist
        .iter()
        .map(|c| serialize_eco_checklist_item(&state, Some(&member_names), c))
        .collect();

    ok_v2(json!({
        "eco": eco,
        "workflow": workflow.as_ref().map(serialize_eco_workflow),
        "checklist": serialized_checklist,
        "superseded_signoffs": superseded_signoffs,
    }))
}

async fn post_ecm_eco_approve(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_write_role_before_parse(&principal, Permission::ApproveEco)?;
    let req: ApproveEcoBody = if body.is_empty() {
        ApproveEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;

    let mut eco = find_company_eco(&db, &company, &eco_id)?;

    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' is already implemented"
        )));
    }
    if eco.status.eq_ignore_ascii_case("rejected") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' was rejected and cannot be approved"
        )));
    }

    let active_member_count = crate::v2::auth_routes::count_active_tenant_members(&state, &tenant)?;
    let is_admin = principal.actor.roles.contains(&Role::Admin);
    let is_solo_local_owner = matches!(
        state.auth.mode(),
        AuthMode::LocalSingleOwner { owner_user_id, .. } if owner_user_id == &principal.user_id
    ) && active_member_count <= 1;
    let solo_unmanaged_draft = is_solo_local_owner
        && eco.workflow_id.is_none()
        && eco.lane.is_none()
        && eco.status.eq_ignore_ascii_case("draft");

    let active_wf = resolve_active_workflow_for_eco(&db, &company, &eco, true)?;
    let mut override_used = enforce_eco_separation_of_duties(
        &db,
        &company,
        &eco,
        active_wf.as_ref(),
        &principal,
        req.single_owner_override,
        active_member_count,
        solo_unmanaged_draft,
    )?;

    if !solo_unmanaged_draft {
        let signoffs = db
            .list_eco_signoffs(&company, &eco_id)
            .map_err(map_erp_err_v2)?;
        let checklist = db
            .list_eco_checklist_items(&company, &eco_id)
            .map_err(map_erp_err_v2)?;
        let progress = evaluate_workflow_approval_progress(
            &db,
            &company,
            &eco,
            active_wf.as_ref(),
            &signoffs,
            &checklist,
        )?;
        if !progress.ready_to_approve {
            if req.single_owner_override && is_admin && active_member_count <= 1 {
                if !override_used {
                    let wf_label = active_wf
                        .as_ref()
                        .map(|w| w.name.as_str())
                        .unwrap_or("Default Workflow");
                    let audit_comment = EcoCommentRow {
                        id: format!("CMT-OVERRIDE-{}", Uuid::now_v7()),
                        eco_id: eco.eco_id.clone(),
                        company: company.clone(),
                        author_id: principal.user_id.clone(),
                        author_name: principal.display_name.clone(),
                        body: format!(
                            "Single-owner administrator override applied by {} ({}) for workflow approval under '{}'.",
                            principal.display_name, principal.user_id, wf_label
                        ),
                        mentions_json: "[]".to_string(),
                        created_at: Utc::now().to_rfc3339(),
                    };
                    db.insert_eco_comment(&audit_comment)
                        .map_err(map_erp_err_v2)?;
                }
                override_used = true;
            } else {
                let mut reasons = Vec::new();
                if !progress.remaining_stages.is_empty() {
                    reasons.push(format!(
                        "pending CCB stage signoff(s): {}",
                        progress.remaining_stages.join(", ")
                    ));
                }
                if progress.incomplete_required_checklist_count > 0 {
                    reasons.push(format!(
                        "{} required checklist item(s) incomplete",
                        progress.incomplete_required_checklist_count
                    ));
                }
                if !progress.missing_required_artifacts.is_empty() {
                    let art_reasons: Vec<String> = progress
                        .missing_required_artifact_reasons
                        .iter()
                        .filter_map(|v| {
                            let art = v["artifact"].as_str()?;
                            let reason = v["reason"].as_str()?;
                            Some(format!("{art} ({reason})"))
                        })
                        .collect();
                    let summary = if art_reasons.is_empty() {
                        progress.missing_required_artifacts.join(", ")
                    } else {
                        art_reasons.join("; ")
                    };
                    reasons.push(format!("missing required artifact(s): {summary}"));
                }
                return Err(ApiV2Err {
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    code: "WORKFLOW_SIGNOFFS_INCOMPLETE",
                    message: format!(
                        "ECO '{}' cannot be approved yet: {}",
                        eco.eco_id,
                        reasons.join("; ")
                    ),
                    details: json!({
                        "eco_id": eco.eco_id,
                        "workflow_id": active_wf.as_ref().map(|w| w.workflow_id.as_str()),
                        "workflow_name": active_wf.as_ref().map(|w| w.name.as_str()),
                        "remaining_stages": progress.remaining_stages,
                        "incomplete_required_checklist_items": progress.incomplete_required_checklist_items,
                        "incomplete_required_checklist_count": progress.incomplete_required_checklist_count,
                        "missing_required_artifacts": progress.missing_required_artifacts,
                        "missing_required_artifact_reasons": progress.missing_required_artifact_reasons,
                        "active_member_count": active_member_count,
                        "single_owner_override_allowed": is_admin && active_member_count <= 1,
                    }),
                });
            }
        }
    }

    let checklist_for_gate = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    enforce_checklist_linked_fit_rule_gates(
        &db,
        &company,
        &eco,
        active_wf.as_ref(),
        &checklist_for_gate,
    )?;
    enforce_eco_fit_rule_gates(&db, &company, &eco)?;

    eco.status = "approved".to_string();

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.approved",
        json!({
            "eco_id": eco_id,
            "approved_by": principal.user_id,
            "note": req.note,
            "single_owner_override": override_used,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.approved",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "eco": eco,
        "single_owner_override": override_used,
    }))
}

async fn post_ecm_eco_reject(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RejectEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_ccb_reviewer_write(&principal, &company)?;

    let reason = req.reason.trim();
    if reason.is_empty() {
        return Err(ApiV2Err::validation(
            "rejection reason must not be empty",
        ));
    }

    let mut eco = find_company_eco(&db, &company, &eco_id)?;
    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' is already implemented and cannot be rejected"
        )));
    }
    if eco.status.eq_ignore_ascii_case("draft") {
        return Err(ApiV2Err::conflict(format!(
            "ECO must be submitted for review before it can be rejected; current status is '{}'",
            eco.status
        )));
    }
    eco.status = "rejected".to_string();
    eco.rejected_reason = Some(reason.to_string());

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.rejected",
        json!({
            "eco_id": eco_id,
            "rejected_by": principal.user_id,
            "reason": reason,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.rejected",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "reason": reason,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({ "eco": eco }))
}

async fn post_ecm_eco_request_changes(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RequestChangesEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_ccb_reviewer_write(&principal, &company)?;

    let note = req.note.trim();
    if note.is_empty() {
        return Err(ApiV2Err::validation(
            "changes_requested note must not be empty",
        ));
    }

    let mut eco = find_company_eco(&db, &company, &eco_id)?;
    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' is already implemented and cannot be returned for changes"
        )));
    }
    if eco.status.eq_ignore_ascii_case("draft") {
        return Err(ApiV2Err::conflict(format!(
            "ECO must be submitted for review before changes can be requested; current status is '{}'",
            eco.status
        )));
    }
    eco.status = "changes_requested".to_string();
    eco.changes_requested_note = Some(note.to_string());

    let superseded_signoffs = supersede_approved_signoffs(&db, &company, &eco_id)?;

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let mentions = extract_at_mentions(note);
    let comment = EcoCommentRow {
        id: format!("CMT-CHG-{}", Uuid::now_v7()),
        eco_id: eco_id.clone(),
        company: company.clone(),
        author_id: principal.user_id.clone(),
        author_name: principal.display_name.clone(),
        body: format!("Changes requested: {note}"),
        mentions_json: serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".into()),
        created_at: Utc::now().to_rfc3339(),
    };
    db.insert_eco_comment(&comment).map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.changes_requested",
        json!({
            "eco_id": eco_id,
            "requested_by": principal.user_id,
            "note": note,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.changes_requested",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "note": note,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "eco": eco,
        "superseded_signoffs": superseded_signoffs,
    }))
}

// ---- CCB Stage Sign-offs, Checklist & Threaded Comments ----

#[derive(Debug, Deserialize)]
struct EcoSignoffBody {
    #[serde(default)]
    company: Option<String>,
    stage_id: String,
    #[serde(default)]
    stage_name: Option<String>,
    #[serde(default)]
    role: Option<String>,
    decision: String, // "approved" | "rejected" | "changes_requested"
    #[serde(default)]
    comment: Option<String>,
    #[serde(default)]
    single_owner_override: bool,
}

async fn post_ecm_eco_signoff(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_ccb_signoff_actor_before_parse(&principal)?;
    let req: EcoSignoffBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    if !principal.actor.can_access_scope(&company, None) {
        return Err(ApiV2Err::forbidden(format!(
            "Insufficient company scope for '{}'",
            company.as_str()
        )));
    }

    let decision = match req.decision.trim().to_ascii_lowercase().as_str() {
        "approved" | "approve" => "approved".to_string(),
        "rejected" | "reject" => "rejected".to_string(),
        "changes_requested" | "request_changes" => "changes_requested".to_string(),
        other => {
            return Err(ApiV2Err::validation(format!(
                "invalid sign-off decision '{other}'; expected approved, rejected, or changes_requested"
            )));
        }
    };
    let stage_id = req.stage_id.trim();
    if stage_id.is_empty() {
        return Err(ApiV2Err::validation("stage_id must not be empty"));
    }

    let mut eco = find_company_eco(&db, &company, &eco_id)?;
    if !eco.status.eq_ignore_ascii_case("in_review") {
        return Err(ApiV2Err::conflict(format!(
            "ECO must be submitted for review before CCB sign-off; current status is '{}'",
            eco.status
        )));
    }

    let workflow = resolve_active_workflow_for_eco(&db, &company, &eco, true)?;
    let mut ordered_stages: Vec<(usize, EcoWorkflowStage)> = workflow
        .as_ref()
        .map(parse_workflow_stages)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .collect();
    ordered_stages.sort_by_key(|(orig_idx, st)| (st.order, *orig_idx));
    let sorted_stages: Vec<EcoWorkflowStage> =
        ordered_stages.into_iter().map(|(_, st)| st).collect();
    let stage_pos = sorted_stages.iter().position(|s| s.stage_id == stage_id);
    if !sorted_stages.is_empty() && stage_pos.is_none() {
        return Err(ApiV2Err::validation(format!(
            "Stage '{stage_id}' is not part of the active workflow for ECO '{eco_id}'"
        )));
    }
    let stage_def = stage_pos.map(|idx| sorted_stages[idx].clone());

    // Strict stage role isolation: match stage `roles` against caller's actual roles
    // (Role::Admin retains explicit admin fallback; Role::Engineer cannot sign QA/Mfg stages).
    let role_authorized = match stage_def.as_ref() {
        Some(st) => actor_matches_stage_roles(&principal.actor.roles, &st.roles),
        None => Authorizer::check_any(&principal.actor, CCB_REVIEWER_PERMISSIONS, &company, None)
            .is_ok(),
    };
    if !role_authorized {
        return Err(ApiV2Err::forbidden(format!(
            "Your role is not authorized to sign off CCB stage '{stage_id}'"
        )));
    }

    // Enforce sequential stage ordering before recording signoff.
    let prior_signoffs = db
        .list_eco_signoffs(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    if let Some(target_idx) = stage_pos {
        let target_stage = &sorted_stages[target_idx];
        let target_is_sequential = target_stage.mode.trim().eq_ignore_ascii_case("sequential");
        let mut blocking_stages = Vec::new();
        for prev in &sorted_stages[..target_idx] {
            let must_precede = prev.order < target_stage.order || target_is_sequential;
            if must_precede {
                let required_approvals = prev.min_approvals.max(1) as usize;
                let approved_count = stage_approved_actor_count(&prev.stage_id, &prior_signoffs);
                if approved_count < required_approvals {
                    blocking_stages.push(prev.stage_id.clone());
                }
            }
        }
        if !blocking_stages.is_empty() {
            return Err(ApiV2Err {
                status: StatusCode::UNPROCESSABLE_ENTITY,
                code: "WORKFLOW_STAGE_ORDER_VIOLATION",
                message: format!(
                    "CCB stage '{}' cannot be signed off before preceding stage(s) complete: {}",
                    target_stage.name,
                    blocking_stages.join(", ")
                ),
                details: json!({
                    "eco_id": eco_id,
                    "stage_id": stage_id,
                    "blocking_stages": blocking_stages,
                }),
            });
        }
    }

    let active_member_count = crate::v2::auth_routes::count_active_tenant_members(&state, &tenant)?;
    let override_used = if decision == "approved" {
        enforce_eco_separation_of_duties(
            &db,
            &company,
            &eco,
            workflow.as_ref(),
            &principal,
            req.single_owner_override,
            active_member_count,
            false,
        )?
    } else {
        false
    };

    let stage_name = req
        .stage_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| stage_def.as_ref().map(|s| s.name.clone()))
        .unwrap_or_else(|| stage_id.to_string());
    let role_label = req
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            stage_def
                .as_ref()
                .and_then(|s| s.roles.first().cloned())
        })
        .unwrap_or_else(|| {
            principal
                .actor
                .roles
                .first()
                .map(|r| serde_json::to_string(r).unwrap_or_default().trim_matches('"').to_string())
                .unwrap_or_else(|| "reviewer".to_string())
        });
    let comment_opt = req
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let member_names = build_member_display_name_map(&state, &tenant);
    let signoff_actor_name =
        resolve_optional_actor_display_name(&state, Some(&member_names), &principal.user_id)
            .unwrap_or_else(|| principal.display_name.clone());
    let signoff = EcoSignoffRow {
        id: format!("SGN-{}", Uuid::now_v7()),
        eco_id: eco_id.clone(),
        company: company.clone(),
        stage_id: stage_id.to_string(),
        stage_name,
        role: role_label,
        actor_id: principal.user_id.clone(),
        actor_name: signoff_actor_name,
        decision: decision.clone(),
        comment: comment_opt.clone(),
        created_at: Utc::now().to_rfc3339(),
    };
    db.insert_eco_signoff(&signoff).map_err(map_erp_err_v2)?;

    if decision == "changes_requested" {
        let _ = supersede_approved_signoffs(&db, &company, &eco_id)?;
    }

    let mut auto_approved = false;
    let signoffs = db
        .list_eco_signoffs(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let checklist = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let progress = evaluate_workflow_approval_progress(
        &db,
        &company,
        &eco,
        workflow.as_ref(),
        &signoffs,
        &checklist,
    )?;
    let fit_gate_failures = merge_fit_gate_failures(
        evaluate_eco_fit_rule_gates(&db, &company, &eco)?,
        evaluate_checklist_linked_fit_rule_gates(
            &db,
            &company,
            &eco,
            workflow.as_ref(),
            &checklist,
        )?,
    );

    if decision == "rejected" {
        eco.status = "rejected".to_string();
        eco.rejected_reason = comment_opt.or_else(|| Some(format!("Rejected at stage '{stage_id}'")));
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
            .map_err(map_erp_err_v2)?;
    } else if decision == "changes_requested" {
        eco.status = "changes_requested".to_string();
        eco.changes_requested_note =
            comment_opt.or_else(|| Some(format!("Changes requested at stage '{stage_id}'")));
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
            .map_err(map_erp_err_v2)?;
    } else if progress.ready_to_approve
        && fit_gate_failures.is_empty()
        && !eco.status.eq_ignore_ascii_case("approved")
    {
        eco.status = "approved".to_string();
        auto_approved = true;
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
            .map_err(map_erp_err_v2)?;
    }

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.signoff_recorded",
        json!({
            "eco_id": eco_id,
            "signoff_id": signoff.id,
            "stage_id": signoff.stage_id,
            "decision": signoff.decision,
            "auto_approved": auto_approved,
            "single_owner_override": override_used,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.signoff_recorded",
            "company": company.as_str(),
            "eco_id": eco_id,
            "stage_id": signoff.stage_id,
            "decision": signoff.decision,
            "auto_approved": auto_approved,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "signoff": serialize_eco_signoff(&state, Some(&member_names), &signoff),
        "eco": eco,
        "auto_approved": auto_approved,
        "single_owner_override": override_used,
        "remaining_stages": progress.remaining_stages,
        "incomplete_required_checklist_items": progress.incomplete_required_checklist_items,
        "incomplete_required_checklist_count": progress.incomplete_required_checklist_count,
        "missing_required_artifacts": progress.missing_required_artifacts,
        "missing_required_artifact_reasons": progress.missing_required_artifact_reasons,
        "fit_gate_failures": fit_gate_failures,
    }))
}

#[derive(Debug, Deserialize)]
struct PatchEcoChecklistItemBody {
    #[serde(default)]
    company: Option<String>,
    completed: bool,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    required: Option<bool>,
}

async fn patch_ecm_eco_checklist_item(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id, item_id)): AxumPath<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: PatchEcoChecklistItemBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let mut eco = find_company_eco(&db, &company, &eco_id)?;
    let existing_items = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let mut item = existing_items
        .into_iter()
        .find(|c| c.id == item_id)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "checklist item '{item_id}' not found on ECO '{eco_id}'"
            ))
        })?;

    if req.required.is_some() || req.label.is_some() {
        enforce_tenant_write(&principal, &company, None, Permission::ApproveEco)?;
    }
    let status_lower = eco.status.trim().to_ascii_lowercase();
    if matches!(
        status_lower.as_str(),
        "approved" | "implemented" | "released" | "rejected"
    ) {
        return Err(ApiV2Err::conflict(format!(
            "Cannot modify checklist items on an ECO in '{}' status",
            eco.status
        )));
    }
    if status_lower == "in_review" && item.required && req.required == Some(false) {
        return Err(ApiV2Err::conflict(
            "Cannot downgrade a required checklist item while ECO is in review",
        ));
    }

    item.completed = req.completed;
    if req.completed {
        item.completed_by = Some(principal.user_id.clone());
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

    db.upsert_eco_checklist_item(&item)
        .map_err(map_erp_err_v2)?;

    let mut auto_approved = false;
    if eco.status.eq_ignore_ascii_case("in_review") {
        let workflow = resolve_active_workflow_for_eco(&db, &company, &eco, true)?;
        let signoffs = db
            .list_eco_signoffs(&company, &eco_id)
            .map_err(map_erp_err_v2)?;
        let checklist = db
            .list_eco_checklist_items(&company, &eco_id)
            .map_err(map_erp_err_v2)?;
        let progress = evaluate_workflow_approval_progress(
            &db,
            &company,
            &eco,
            workflow.as_ref(),
            &signoffs,
            &checklist,
        )?;
        let fit_gate_failures = merge_fit_gate_failures(
            evaluate_eco_fit_rule_gates(&db, &company, &eco)?,
            evaluate_checklist_linked_fit_rule_gates(
                &db,
                &company,
                &eco,
                workflow.as_ref(),
                &checklist,
            )?,
        );
        if progress.ready_to_approve && fit_gate_failures.is_empty() {
            eco.status = "approved".to_string();
            auto_approved = true;
            db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
                .map_err(map_erp_err_v2)?;
        }
    }

    let member_names = build_member_display_name_map(&state, &tenant);
    ok_v2(json!({
        "item": serialize_eco_checklist_item(&state, Some(&member_names), &item),
        "eco": eco,
        "auto_approved": auto_approved,
    }))
}

#[derive(Debug, Deserialize)]
struct PostEcoCommentBody {
    #[serde(default)]
    company: Option<String>,
    body: String,
}

async fn get_ecm_eco_comments(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let _ = find_company_eco(&db, &company, &eco_id)?;
    let rows = db
        .list_eco_comments(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    let comments: Vec<Value> = rows.iter().map(serialize_eco_comment).collect();

    ok_v2(json!({
        "company": company.as_str(),
        "eco_id": eco_id,
        "comments": comments,
    }))
}

async fn post_ecm_eco_comment(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    enforce_ccb_comment_actor_before_parse(&principal)?;
    let req: PostEcoCommentBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    if !principal.actor.can_access_scope(&company, None) {
        return Err(ApiV2Err::forbidden(format!(
            "Insufficient company scope for '{}'",
            company.as_str()
        )));
    }

    let _ = find_company_eco(&db, &company, &eco_id)?;
    let comment_body = req.body.trim();
    if comment_body.is_empty() {
        return Err(ApiV2Err::validation("comment body must not be empty"));
    }

    let mentions = extract_at_mentions(comment_body);
    let row = EcoCommentRow {
        id: format!("CMT-{}", Uuid::now_v7()),
        eco_id: eco_id.clone(),
        company: company.clone(),
        author_id: principal.user_id.clone(),
        author_name: principal.display_name.clone(),
        body: comment_body.to_string(),
        mentions_json: serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".into()),
        created_at: Utc::now().to_rfc3339(),
    };
    db.insert_eco_comment(&row).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.comment_added",
            "company": company.as_str(),
            "eco_id": eco_id,
            "comment_id": row.id,
            "author_id": row.author_id,
            "author_name": row.author_name,
            "body": row.body,
            "mentions": mentions,
        }),
    );

    created_v2(json!({
        "comment": serialize_eco_comment(&row),
    }))
}

fn apply_eco_bom_redlines_to_wo_components(
    wo_id: &str,
    components: &mut Vec<WorkOrderComponentRecord>,
    bom_changes: &[EcoBomChangeRecord],
    order_qty: Decimal,
    item_name_by_id: &BTreeMap<String, String>,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    for ch in bom_changes {
        let target_part = ch.part_id.as_str().trim();
        if target_part.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                let req_qty = ch.qty_per.unwrap_or(Decimal::ONE) * order_qty;
                if let Some(existing) = components
                    .iter_mut()
                    .find(|c| c.part_id.as_str() == target_part)
                {
                    existing.qty_required = req_qty.max(existing.qty_issued);
                    if let Some(u) = ch.unit {
                        existing.unit = u;
                    }
                } else {
                    let desc = item_name_by_id
                        .get(target_part)
                        .cloned()
                        .unwrap_or_else(|| target_part.to_string());
                    components.push(WorkOrderComponentRecord {
                        part_id: PartId::new(target_part),
                        description: desc,
                        qty_required: req_qty,
                        qty_issued: Decimal::ZERO,
                        unit: ch.unit.unwrap_or(Unit::Ea),
                    });
                }
            }
            "remove" => {
                let mut kept = Vec::with_capacity(components.len());
                for mut c in std::mem::take(components) {
                    if c.part_id.as_str() == target_part {
                        if c.qty_issued > Decimal::ZERO {
                            // Never silently delete a component line that already has issued WIP!
                            c.qty_required = c.qty_issued;
                            let cutover_note =
                                "[ECO CUTOVER: MIGO 262 return / scrap disposition required — component removed]";
                            if !c.description.contains("ECO CUTOVER:") {
                                c.description = format!("{} {}", c.description.trim(), cutover_note);
                            }
                            warnings.push(json!({
                                "work_order_id": wo_id,
                                "action": "remove",
                                "part_id": target_part,
                                "qty_issued": c.qty_issued.to_string(),
                                "unit": c.unit,
                                "required_action": "migo_262_return_or_scrap_disposition",
                                "message": format!(
                                    "WO '{}' already has {} {} of '{}' issued to WIP — preserved line for MIGO 262 return / scrap disposition instead of silent deletion",
                                    wo_id, c.qty_issued, c.unit, target_part
                                ),
                            }));
                            kept.push(c);
                        }
                    } else {
                        kept.push(c);
                    }
                }
                *components = kept;
            }
            "change_qty" | "update_qty" => {
                if let Some(q) = ch.qty_per {
                    let req_qty = q * order_qty;
                    for c in components.iter_mut() {
                        if c.part_id.as_str() == target_part {
                            if c.qty_issued > req_qty {
                                let over_issued = c.qty_issued - req_qty;
                                c.qty_required = c.qty_issued;
                                let cutover_note = format!(
                                    "[ECO CUTOVER: MIGO 262 return of {} {} recommended — new required qty is {}]",
                                    over_issued, c.unit, req_qty
                                );
                                if !c.description.contains("ECO CUTOVER:") {
                                    c.description =
                                        format!("{} {}", c.description.trim(), cutover_note);
                                }
                                warnings.push(json!({
                                    "work_order_id": wo_id,
                                    "action": "change_qty",
                                    "part_id": target_part,
                                    "qty_issued": c.qty_issued.to_string(),
                                    "new_qty_required": req_qty.to_string(),
                                    "over_issued_qty": over_issued.to_string(),
                                    "unit": c.unit,
                                    "required_action": "migo_262_return_excess",
                                    "message": format!(
                                        "WO '{}' already has {} {} of '{}' issued (exceeds new requirement {}) — capped qty_required at issued qty",
                                        wo_id, c.qty_issued, c.unit, target_part, req_qty
                                    ),
                                }));
                            } else {
                                c.qty_required = req_qty;
                            }
                            if let Some(u) = ch.unit {
                                c.unit = u;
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
                    let repl_desc = item_name_by_id
                        .get(repl)
                        .cloned()
                        .unwrap_or_else(|| repl.to_string());
                    let mut additions: Vec<WorkOrderComponentRecord> = Vec::new();
                    for c in components.iter_mut() {
                        if c.part_id.as_str() == target_part {
                            if c.qty_issued > Decimal::ZERO {
                                // Preserve the issued old part line intact for WIP / MIGO 262 integrity!
                                let new_total_req = ch
                                    .qty_per
                                    .map(|q| q * order_qty)
                                    .unwrap_or(c.qty_required);
                                let remaining_qty = if new_total_req > c.qty_issued {
                                    new_total_req - c.qty_issued
                                } else {
                                    new_total_req
                                };
                                let issued_qty = c.qty_issued;
                                let line_unit = ch.unit.unwrap_or(c.unit);
                                c.qty_required = issued_qty;
                                let cutover_note = format!(
                                    "[ECO CUTOVER: MIGO 262 return / MRB disposition required — replaced by {repl}]"
                                );
                                if !c.description.contains("ECO CUTOVER:") {
                                    c.description =
                                        format!("{} {}", c.description.trim(), cutover_note);
                                }
                                additions.push(WorkOrderComponentRecord {
                                    part_id: PartId::new(repl),
                                    description: repl_desc.clone(),
                                    qty_required: remaining_qty,
                                    qty_issued: Decimal::ZERO,
                                    unit: line_unit,
                                });
                                warnings.push(json!({
                                    "work_order_id": wo_id,
                                    "action": "replace_part",
                                    "old_part_id": target_part,
                                    "replacement_part_id": repl,
                                    "qty_issued": issued_qty.to_string(),
                                    "remaining_qty_required": remaining_qty.to_string(),
                                    "unit": line_unit,
                                    "required_action": "migo_262_return_or_mrb_disposition",
                                    "message": format!(
                                        "WO '{}' already has {} {} of '{}' issued — preserved old line (capped at issued qty) and appended replacement '{}' for {} {}",
                                        wo_id, issued_qty, line_unit, target_part, repl, remaining_qty, line_unit
                                    ),
                                }));
                            } else {
                                c.part_id = PartId::new(repl);
                                c.description = repl_desc.clone();
                                if let Some(q) = ch.qty_per {
                                    c.qty_required = q * order_qty;
                                }
                                if let Some(u) = ch.unit {
                                    c.unit = u;
                                }
                            }
                        }
                    }
                    for add_line in additions {
                        if let Some(existing_new) = components
                            .iter_mut()
                            .find(|c| c.part_id == add_line.part_id && c.qty_issued.is_zero())
                        {
                            existing_new.qty_required += add_line.qty_required;
                        } else {
                            components.push(add_line);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    warnings
}

fn select_single_bom_for_work_order<'a>(
    boms: &'a [BomRecord],
    wo: &WorkOrderRecord,
    eco: &EcoRecord,
    today: NaiveDate,
) -> Option<&'a BomRecord> {
    if let Some(ref bom_id) = wo.bom_id
        && let Some(found) = boms.iter().find(|b| b.id == *bom_id)
    {
        return Some(found);
    }

    let same_part_and_plant: Vec<&BomRecord> = boms
        .iter()
        .filter(|b| b.parent_item_id == wo.item_id && b.plant_id == wo.plant_id)
        .collect();
    let pool: Vec<&BomRecord> = if !same_part_and_plant.is_empty() {
        same_part_and_plant
    } else {
        boms.iter()
            .filter(|b| b.parent_item_id == wo.item_id)
            .collect()
    };
    if pool.is_empty() {
        return None;
    }

    if let Some(found) = pool
        .iter()
        .copied()
        .filter(|b| b.revision == wo.revision)
        .max_by(|a, b| a.valid_from.cmp(&b.valid_from).then(a.id.cmp(&b.id)))
    {
        return Some(found);
    }
    if let Some(found) = pool
        .iter()
        .copied()
        .filter(|b| b.revision == eco.from_rev)
        .max_by(|a, b| a.valid_from.cmp(&b.valid_from).then(a.id.cmp(&b.id)))
    {
        return Some(found);
    }

    if let Some(found) = pool
        .iter()
        .copied()
        .filter(|b| {
            b.valid_from.is_none_or(|d| d <= today) && b.valid_to.is_none_or(|d| d >= today)
        })
        .max_by(|a, b| {
            a.valid_from
                .cmp(&b.valid_from)
                .then(a.revision.as_str().cmp(b.revision.as_str()))
                .then(a.id.cmp(&b.id))
        })
    {
        return Some(found);
    }

    pool.into_iter().max_by(|a, b| {
        a.revision
            .as_str()
            .cmp(b.revision.as_str())
            .then(a.id.cmp(&b.id))
    })
}

fn merge_ops_issued_into_wo_components(
    components: &mut Vec<WorkOrderComponentRecord>,
    ops_wo: Option<&WorkOrder>,
    item_name_by_id: &BTreeMap<String, String>,
) {
    let Some(ops_wo) = ops_wo else {
        return;
    };
    let mut ops_by_part: BTreeMap<String, (Decimal, Decimal, Unit)> = BTreeMap::new();
    for r in &ops_wo.reservations {
        let entry = ops_by_part
            .entry(r.part_id.as_str().to_string())
            .or_insert((Decimal::ZERO, Decimal::ZERO, r.required_qty.unit));
        entry.0 += r.issued_qty.max(Decimal::ZERO);
        entry.1 += r.required_qty.value.max(Decimal::ZERO);
    }
    let components_started_empty = components.is_empty();
    for (part_id, (ops_issued, ops_required, ops_unit)) in ops_by_part {
        let existing_indices: Vec<usize> = components
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c.part_id.as_str() == part_id).then_some(i))
            .collect();
        if let Some(&first_idx) = existing_indices.first() {
            let existing_issued: Decimal = existing_indices
                .iter()
                .map(|&i| components[i].qty_issued)
                .sum();
            if ops_issued > existing_issued {
                components[first_idx].qty_issued += ops_issued - existing_issued;
            }
            let eff_issued = components[first_idx].qty_issued;
            if components[first_idx].qty_required < eff_issued {
                components[first_idx].qty_required = eff_issued;
            }
        } else if ops_issued > Decimal::ZERO
            || (components_started_empty && ops_required > Decimal::ZERO)
        {
            let desc = item_name_by_id
                .get(&part_id)
                .cloned()
                .unwrap_or_else(|| part_id.clone());
            components.push(WorkOrderComponentRecord {
                part_id: PartId::new(&part_id),
                description: desc,
                qty_required: ops_required.max(ops_issued),
                qty_issued: ops_issued,
                unit: ops_unit,
            });
        }
    }
}

async fn post_ecm_eco_push_work_orders(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are read-only on /api/v2/tenants/* write endpoints; submit a proposal instead",
        ));
    }
    if !principal.actor.has_permission(Permission::ApproveEco)
        && !principal.actor.has_permission(Permission::ReleaseProduction)
    {
        return Err(ApiV2Err::forbidden(
            "pushing ECO BOM changes to work orders requires ApproveEco or ReleaseProduction permission",
        ));
    }
    let req: PushWorkOrdersEcoBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    if principal.authorize(&company, Permission::ApproveEco).is_err()
        && principal
            .authorize(&company, Permission::ReleaseProduction)
            .is_err()
    {
        return Err(ApiV2Err::forbidden(
            "pushing ECO BOM changes to work orders requires ApproveEco or ReleaseProduction permission",
        ));
    }

    if req.work_order_ids.is_empty() {
        return Err(ApiV2Err::validation(
            "work_order_ids must specify at least one open work order",
        ));
    }

    let eco = find_company_eco(&db, &company, &eco_id)?;
    if !matches!(
        eco.status.trim().to_ascii_lowercase().as_str(),
        "approved" | "implemented"
    ) {
        return Err(ApiV2Err::validation(format!(
            "Only approved or implemented ECOs can be pushed to open work orders (ECO '{}' is currently '{}')",
            eco.eco_id, eco.status
        )));
    }

    let items = list_all_master_cad::<ItemRecord>(&db, &company)?;
    let item_name_by_id: BTreeMap<String, String> = items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.name.clone()))
        .collect();
    let item_cost_by_id: BTreeMap<String, Decimal> = items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();
    let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
    let today = Utc::now().date_naive();
    let mut ops = OpsEngine::new("v2-ecm-push-wo");
    ops.replay_orders_from_store(db.as_ref(), Some(&company))
        .map_err(map_erp_err_v2)?;

    let mut updated_ids = Vec::new();
    let mut skipped_ids = Vec::new();
    let mut mutated_wos: Vec<WorkOrderRecord> = Vec::new();
    let mut wip_cutover_warnings: Vec<Value> = Vec::new();

    db.with_writer_tx(|tx| {
        for raw_wo_id in &req.work_order_ids {
            let wo_id = raw_wo_id.trim();
            if wo_id.is_empty() {
                continue;
            }
            let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)? else {
                skipped_ids.push(wo_id.to_string());
                continue;
            };
            let ops_wo = ops.work_order(&WorkOrderId::new(wo_id));
            let ops_closed = ops_wo.is_some_and(|o| {
                matches!(
                    o.status,
                    bomcad_ops::WorkOrderStatus::Completed | bomcad_ops::WorkOrderStatus::Closed
                )
            });
            if stored.data.company != company
                || ops_closed
                || matches!(
                    stored.data.status,
                    MasterWorkOrderStatus::Completed
                        | MasterWorkOrderStatus::Closed
                        | MasterWorkOrderStatus::Cancelled
                )
            {
                skipped_ids.push(wo_id.to_string());
                continue;
            }

            let order_qty = stored.data.qty_ordered.max(Decimal::ONE);

            // Hydrate empty `wo.components` from the single matching BomRecord before applying redlines.
            if stored.data.components.is_empty()
                && let Some(matched_bom) =
                    select_single_bom_for_work_order(&boms, &stored.data, &eco, today)
            {
                let parent_lines: Vec<&BomLineRecord> = matched_bom.lines.iter().collect();
                let active_lines: Vec<&BomLineRecord> = parent_lines
                    .iter()
                    .copied()
                    .filter(|l| {
                        l.effective_from.is_none_or(|d| d <= today)
                            && l.effective_to.is_none_or(|d| d >= today)
                    })
                    .collect();
                let seed_lines = if active_lines.is_empty() {
                    parent_lines
                } else {
                    active_lines
                };
                let base_qty = if matched_bom.base_qty > Decimal::ZERO {
                    matched_bom.base_qty
                } else {
                    Decimal::ONE
                };
                for bl in seed_lines {
                    let cid = bl.component_item_id.as_str();
                    let desc = item_name_by_id
                        .get(cid)
                        .cloned()
                        .unwrap_or_else(|| cid.to_string());
                    let qty_required = if base_qty == Decimal::ONE {
                        bl.qty_per * order_qty
                    } else {
                        ((bl.qty_per * order_qty) / base_qty).round_dp(6)
                    };
                    stored.data.components.push(WorkOrderComponentRecord {
                        part_id: bl.component_item_id.clone(),
                        description: desc,
                        qty_required,
                        qty_issued: Decimal::ZERO,
                        unit: bl.unit,
                    });
                }
            }

            // Merge issued component WIP from OpsEngine reservations before applying BOM redlines.
            merge_ops_issued_into_wo_components(
                &mut stored.data.components,
                ops_wo,
                &item_name_by_id,
            );

            let wo_warnings = apply_eco_bom_redlines_to_wo_components(
                wo_id,
                &mut stored.data.components,
                &eco.bom_changes,
                order_qty,
                &item_name_by_id,
            );
            wip_cutover_warnings.extend(wo_warnings);
            if stored.data.item_id == eco.part_id {
                stored.data.revision = eco.to_rev.clone();
            }
            let _ = MasterStore::update(tx, &stored.data, stored.version)?;
            mutated_wos.push(stored.data);
            updated_ids.push(wo_id.to_string());
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let mut events_to_append: Vec<EventEnvelope> = Vec::with_capacity(mutated_wos.len() + 1);
    for wo in &mutated_wos {
        let components_payload: Vec<Value> = wo
            .components
            .iter()
            .map(|c| {
                let std_cost = item_cost_by_id
                    .get(c.part_id.as_str())
                    .copied()
                    .filter(|v| *v > Decimal::ZERO)
                    .map(|v| v.to_string());
                json!({
                    "part_id": c.part_id,
                    "description": c.description,
                    "qty_required": c.qty_required.to_string(),
                    "qty_issued": c.qty_issued.to_string(),
                    "unit": c.unit,
                    "unit_standard_cost": std_cost,
                })
            })
            .collect();
        events_to_append.push(EventEnvelope::new(
            company.clone(),
            Some(wo.plant_id.clone()),
            &principal.actor.id,
            CAD_WRITER_ID,
            "wo",
            &wo.id,
            "wo.components_updated",
            json!({
                "work_order_id": wo.id,
                "eco_id": eco_id,
                "priority": wo.priority,
                "is_rush": wo.is_rush,
                "components_replaced": true,
                "component_count": wo.components.len(),
                "components": components_payload,
            }),
        ));
    }

    events_to_append.push(EventEnvelope::new(
        company.clone(),
        None,
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco_id,
        "eco.work_orders_pushed",
        json!({
            "eco_id": eco_id,
            "updated_work_order_ids": updated_ids,
            "skipped_work_order_ids": skipped_ids,
            "wip_cutover_warnings": wip_cutover_warnings,
        }),
    ));
    db.append(&events_to_append).map_err(map_erp_err_v2)?;

    for wo in &mutated_wos {
        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "wo.components_updated",
                "company": company.as_str(),
                "work_order_id": wo.id,
                "eco_id": eco_id,
                "actor": principal.actor.id,
            }),
        );
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.work_orders_pushed",
            "company": company.as_str(),
            "eco_id": eco_id,
            "updated_count": updated_ids.len(),
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "eco_id": eco_id,
        "updated_count": updated_ids.len(),
        "updated_work_order_ids": updated_ids,
        "skipped_work_order_ids": skipped_ids,
        "wip_cutover_warnings": wip_cutover_warnings,
    }))
}

async fn post_ecm_eco_implement(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, eco_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: ImplementEcoBody = if body.is_empty() {
        ImplementEcoBody::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = resolve_default_plant(&db, &company, None)?;
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::ApproveEco)?;

    let mut eco = find_company_eco(&db, &company, &eco_id)?;

    if eco.status.eq_ignore_ascii_case("implemented") {
        return Err(ApiV2Err::conflict(format!(
            "ECO '{eco_id}' is already implemented"
        )));
    }
    if !eco.status.eq_ignore_ascii_case("approved") {
        return Err(ApiV2Err::validation(format!(
            "ECO must be approved before implementation (ECO '{}' is currently '{}'). Please obtain Engineering approval first.",
            eco.eco_id, eco.status
        )));
    }
    let active_wf_imp = resolve_active_workflow_for_eco(&db, &company, &eco, false)?;
    let checklist_imp = db
        .list_eco_checklist_items(&company, &eco_id)
        .map_err(map_erp_err_v2)?;
    enforce_checklist_linked_fit_rule_gates(
        &db,
        &company,
        &eco,
        active_wf_imp.as_ref(),
        &checklist_imp,
    )?;
    enforce_eco_fit_rule_gates(&db, &company, &eco)?;
    validate_eco_bom_changes(&req.bom_changes)?;
    validate_eco_routing_changes(&req.routing_changes)?;

    let effective_bom_changes: Vec<EcoBomChangeRecord> = if !req.bom_changes.is_empty() {
        req.bom_changes.clone()
    } else {
        eco.bom_changes.clone()
    };
    let effective_routing_changes: Vec<EcoRoutingChangeRecord> = if !req.routing_changes.is_empty() {
        req.routing_changes.clone()
    } else {
        eco.routing_changes.clone()
    };
    validate_eco_bom_changes(&effective_bom_changes)?;
    validate_eco_routing_changes(&effective_routing_changes)?;

    let place_mes_hold = req.place_mes_hold.unwrap_or(true);
    let bump_item_rev = req.bump_item_rev.unwrap_or(true);
    let process_kind = parse_process_kind(eco.process_kind.as_deref())?;
    let today = Utc::now().date_naive();
    let has_explicit_datuv = eco.effective_date.is_some();
    let effective_date = eco.effective_date.unwrap_or(today);

    // Hydrate OpsEngine work orders + MasterStore work orders for blast-radius & stop-work holds.
    let mut ops = OpsEngine::new("v2-ecm-implement");
    ops.replay_orders_from_store(db.as_ref(), Some(&company))
        .map_err(map_erp_err_v2)?;

    let master_wos = list_all_master_cad::<WorkOrderRecord>(&db, &company)?;
    let mut work_orders: Vec<WorkOrder> = ops.work_orders().values().cloned().collect();
    let mut seen_wo_ids: BTreeSet<WorkOrderId> = work_orders.iter().map(|w| w.id.clone()).collect();
    let currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|c| c.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);

    // Hydrate ALL open PurchaseOrders (EventStore + MasterStore) for real PO exposure!
    let purchase_orders =
        hydrate_open_purchase_orders(&db, &company, currency, Vec::new())?;

    for mwo in &master_wos {
        let wid = WorkOrderId::new(&mwo.id);
        if seen_wo_ids.insert(wid.clone())
            && !matches!(
                mwo.status,
                MasterWorkOrderStatus::Completed
                    | MasterWorkOrderStatus::Closed
                    | MasterWorkOrderStatus::Cancelled
            )
        {
            work_orders.push(WorkOrder {
                id: wid,
                company: mwo.company.clone(),
                plant: mwo.plant_id.clone(),
                part_id: mwo.item_id.clone(),
                revision: mwo.revision.clone(),
                planned_qty: Qty::new(mwo.qty_ordered, Unit::Ea),
                completed_qty: mwo.qty_completed,
                scrapped_qty: mwo.qty_scrapped,
                status: bomcad_ops::WorkOrderStatus::Released,
                routing_id: bomcad_ops::RoutingId::new(
                    mwo.routing_id
                        .clone()
                        .unwrap_or_else(|| format!("RT-{}", mwo.item_id.as_str())),
                ),
                wbs_id: mwo.wbs_id.clone(),
                currency,
                functional_currency: currency,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Decimal::ZERO,
                planned_start: mwo.start_date,
                planned_due: mwo.due_date,
                actual_start: None,
                actual_finish: None,
                git_commit: mwo.cad_commit.clone(),
                reservations: Vec::new(),
                confirmations: Vec::new(),
                wip_material_cost: mwo.actual_material_cost,
                wip_labor_cost: mwo.actual_labor_cost,
                wip_machine_cost: mwo.actual_overhead_cost,
                wip_scrapped_cost: mwo.actual_scrap_cost,
                wip_completed_fg_cost: Decimal::ZERO,
                variance_posted: Decimal::ZERO,
                wip_functional_balance: mwo.actual_material_cost
                    + mwo.actual_labor_cost
                    + mwo.actual_overhead_cost,
            });
        }
    }

    // Collect NC programs linked to this part in `tenant_files` or Routings.
    let mut nc_programs: Vec<NcProgramRef> = Vec::new();
    let stored_nc_rows: Vec<(String, String, Option<String>)> = db
        .with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT file_id, filename, linked_entity_id FROM tenant_files WHERE company = ?1",
            )?;
            let mapped = stmt.query_map(params![company.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in mapped.flatten() {
                out.push(row);
            }
            Ok(out)
        })
        .unwrap_or_default();
    for (fid, fname, linked_id) in stored_nc_rows {
        let lower = fname.to_ascii_lowercase();
        let is_nc = lower.ends_with(".nc") || lower.ends_with(".tap") || lower.ends_with(".gcode");
        if is_nc
            && (linked_id.as_deref() == Some(eco.part_id.as_str())
                || fname
                    .to_ascii_lowercase()
                    .contains(&eco.part_id.as_str().to_ascii_lowercase()))
        {
            nc_programs.push(NcProgramRef {
                program_id: fid,
                part_id: eco.part_id.clone(),
                revision: eco.from_rev.clone(),
                work_center_id: None,
                op_seq: eco.affected_op_seq,
                file_path: Some(fname),
            });
        }
    }
    let routings = list_all_master_cad::<RoutingRecord>(&db, &company)?;
    for rt in &routings {
        if rt.item_id == eco.part_id && rt.revision != eco.to_rev {
            for op in &rt.ops {
                if !op.is_outside_process {
                    nc_programs.push(NcProgramRef {
                        program_id: format!("NC-{}-OP{}", rt.id, op.op_seq),
                        part_id: rt.item_id.clone(),
                        revision: rt.revision.clone(),
                        work_center_id: Some(op.work_center_id.clone()),
                        op_seq: Some(op.op_seq),
                        file_path: None,
                    });
                }
            }
        }
    }

    // Hydrate real before_bom & after_bom snapshots from MasterStore BOMs + Item costs for blast-radius PO/stock analysis.
    let all_items = list_all_master_cad::<ItemRecord>(&db, &company)?;
    let cost_by_part: BTreeMap<String, Decimal> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();
    let boms = list_all_master_cad::<BomRecord>(&db, &company)?;
    let existing_part_bom_lines: Vec<BomLineRecord> = select_active_bom_for_eco(&boms, &eco)
        .map(|b| b.lines.clone())
        .unwrap_or_default();
    let before_bom = build_revision_bom_lines(&existing_part_bom_lines, effective_date, &cost_by_part);
    let mut simulated_after_lines = existing_part_bom_lines.clone();
    if !effective_bom_changes.is_empty() {
        apply_eco_bom_changes_to_lines(
            &mut simulated_after_lines,
            &effective_bom_changes,
            effective_date,
            has_explicit_datuv,
        );
    }
    let after_bom = build_revision_bom_lines(&simulated_after_lines, effective_date, &cost_by_part);
    let before_unit_cost: Decimal = before_bom
        .iter()
        .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());
    let after_unit_cost: Decimal = after_bom
        .iter()
        .fold(Decimal::ZERO, |acc, l| acc + l.extended_cost());

    let stock_ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let domain_eco = Eco {
        id: EcoId::new(&eco.eco_id),
        company: company.clone(),
        plant: plant.clone(),
        part_id: eco.part_id.clone(),
        from_rev: eco.from_rev.clone(),
        to_rev: eco.to_rev.clone(),
        title: eco.title.clone(),
        description: eco.reason.clone().unwrap_or_else(|| eco.title.clone()),
        reason: EcoReason::DesignImprovement,
        interchangeability: Interchangeability::NonInterchangeable,
        status: EcoStatus::Approved,
        wbs_id: eco.wbs_id.clone(),
        effective_date,
        serial_from: None,
        git_commit: None,
        currency,
        before_bom,
        after_bom,
        before_unit_cost,
        after_unit_cost,
        before_scene: None,
        after_scene: None,
        rework_cost_per_unit: None,
        blast_radius: None,
        drafted_by: eco
            .drafted_by
            .clone()
            .unwrap_or_else(|| principal.actor.id.clone()),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: Some(principal.actor.id.clone()),
        approved_at: Some(Utc::now()),
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let before_scene_opt = eco
        .before_file_id
        .as_deref()
        .and_then(|fid| read_tenant_file_bytes(&state, &tenant, &db, &company, fid).ok())
        .and_then(|(m, b)| load_scene_from_bytes(&b, &m.filename).ok());
    let after_scene_opt = eco
        .after_file_id
        .as_deref()
        .and_then(|fid| read_tenant_file_bytes(&state, &tenant, &db, &company, fid).ok())
        .and_then(|(m, b)| load_scene_from_bytes(&b, &m.filename).ok());

    let blast_input = BlastRadiusInput {
        before_scene: before_scene_opt.as_ref(),
        after_scene: after_scene_opt.as_ref(),
        stock_ledger: &stock_ledger,
        purchase_orders: &purchase_orders,
        work_orders: &work_orders,
        options: BlastRadiusOptions {
            process_kind,
            affected_op_seq: eco.affected_op_seq,
            use_name_fallback_compare: true,
            ..BlastRadiusOptions::default()
        },
    };

    let blast_report = compute_blast_radius(&domain_eco, &blast_input).map_err(map_erp_err_v2)?;
    let impact = identify_subtractive_stop_work_and_stale_nc(&domain_eco, &blast_report, &nc_programs);

    let mut held_work_orders: Vec<String> = Vec::new();
    if place_mes_hold {
        for hold in &impact.stop_work_holds {
            let wo_id = &hold.work_order_id;
            if ops.work_order(wo_id).is_some() {
                let _ = ops.place_eco_hold(
                    db.as_ref(),
                    &principal.actor,
                    wo_id,
                    &eco.eco_id,
                    &hold.reason,
                    today,
                    hold.nc_stale,
                );
            } else {
                // Emit canonical `wo.eco_hold_placed` even for MasterStore-only open WOs.
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(hold.plant.clone()),
                    &principal.actor.id,
                    "v2-ecm-implement",
                    "wo",
                    wo_id.as_str(),
                    "wo.eco_hold_placed",
                    json!({
                        "work_order_id": wo_id.as_str(),
                        "eco_id": eco.eco_id,
                        "reason": hold.reason,
                        "placed_date": today.to_string(),
                        "nc_stale": hold.nc_stale,
                    }),
                );
                let _ = db.append(&[ev]);
            }
            // Mirror `OnHold` status back into MasterStore WorkOrderRecord.
            db.with_writer_tx(|tx| {
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id.as_str())? {
                    stored.data.status = MasterWorkOrderStatus::OnHold;
                    let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                }
                Ok(())
            })
            .map_err(map_erp_err_v2)?;
            held_work_orders.push(wo_id.as_str().to_string());
        }
    }

    let stale_nc_programs: Vec<String> = impact
        .stale_nc_programs
        .iter()
        .map(|p| p.program_id.clone())
        .collect();

    // 1. Scan open MasterStore Purchase Orders for obsolete removed/replaced parts,
    //    auto-stage draft replacement PRs for newly added/replaced bought parts,
    //    and collect WIP cutover warnings for open WOs that already issued removed/replaced parts.
    let mut removed_or_replaced_parts: BTreeSet<String> = BTreeSet::new();
    let mut replaced_by_map: BTreeMap<String, String> = BTreeMap::new();
    let mut new_or_replacement_parts: Vec<(PartId, Decimal, Option<Unit>, Option<String>)> =
        Vec::new();
    for ch in &effective_bom_changes {
        let part_str = ch.part_id.as_str().trim();
        if part_str.is_empty() {
            continue;
        }
        match ch.action.trim().to_ascii_lowercase().as_str() {
            "remove" => {
                removed_or_replaced_parts.insert(part_str.to_string());
            }
            "replace_part" | "replace" => {
                removed_or_replaced_parts.insert(part_str.to_string());
                if let Some(ref repl) = ch.replacement_part_id
                    && !repl.as_str().trim().is_empty()
                {
                    let repl_str = repl.as_str().trim().to_string();
                    replaced_by_map.insert(part_str.to_string(), repl_str.clone());
                    new_or_replacement_parts.push((
                        PartId::new(repl_str),
                        ch.qty_per.unwrap_or(Decimal::ONE),
                        ch.unit,
                        Some(part_str.to_string()),
                    ));
                }
            }
            "add" => {
                new_or_replacement_parts.push((
                    PartId::new(part_str),
                    ch.qty_per.unwrap_or(Decimal::ONE),
                    ch.unit,
                    None,
                ));
            }
            _ => {}
        }
    }

    let mut obsolete_po_alerts: Vec<Value> = Vec::new();
    let mut obsolete_po_open_qty_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
    if !removed_or_replaced_parts.is_empty() {
        let master_pos = list_all_master_cad::<PurchaseOrderRecord>(&db, &company)?;
        for po in &master_pos {
            if matches!(
                po.status,
                MasterPoStatus::Received | MasterPoStatus::Closed | MasterPoStatus::Cancelled
            ) {
                continue;
            }
            for line in &po.lines {
                let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
                if open_qty > Decimal::ZERO
                    && removed_or_replaced_parts.contains(line.item_id.as_str())
                {
                    *obsolete_po_open_qty_by_part
                        .entry(line.item_id.as_str().to_string())
                        .or_insert(Decimal::ZERO) += open_qty;
                    let exposure_val = (open_qty * line.unit_cost).round_dp(2);
                    obsolete_po_alerts.push(json!({
                        "po_id": po.id,
                        "vendor_id": po.vendor_id.as_str(),
                        "po_status": po.status.as_str(),
                        "line_no": line.line_no,
                        "part_id": line.item_id.as_str(),
                        "replacement_part_id": replaced_by_map.get(line.item_id.as_str()),
                        "open_qty": open_qty.to_string(),
                        "unit": line.unit,
                        "open_exposure_value": exposure_val.to_string(),
                        "currency": po.currency,
                        "action": "cancel_or_change_po",
                        "eco_id": eco.eco_id,
                    }));
                }
            }
        }
    }

    let mut wip_cutover_warnings: Vec<Value> = Vec::new();
    let mut open_parent_wo_qty = Decimal::ZERO;
    for wo in &master_wos {
        if matches!(
            wo.status,
            MasterWorkOrderStatus::Completed
                | MasterWorkOrderStatus::Closed
                | MasterWorkOrderStatus::Cancelled
        ) {
            continue;
        }
        if wo.item_id == eco.part_id {
            open_parent_wo_qty += (wo.qty_ordered - wo.qty_completed).max(Decimal::ZERO);
            for comp in &wo.components {
                if comp.qty_issued > Decimal::ZERO
                    && removed_or_replaced_parts.contains(comp.part_id.as_str())
                {
                    let repl_opt = replaced_by_map.get(comp.part_id.as_str());
                    wip_cutover_warnings.push(json!({
                        "work_order_id": wo.id,
                        "part_id": comp.part_id.as_str(),
                        "replacement_part_id": repl_opt,
                        "qty_issued": comp.qty_issued.to_string(),
                        "unit": comp.unit,
                        "required_action": "migo_262_return_or_mrb_disposition",
                        "message": format!(
                            "Open WO '{}' already has {} {} of '{}' issued to WIP — requires MIGO 262 return or MRB disposition upon cutover",
                            wo.id, comp.qty_issued, comp.unit, comp.part_id.as_str()
                        ),
                    }));
                }
            }
        }
    }

    let item_by_id: BTreeMap<String, &ItemRecord> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i))
        .collect();
    let mut prs_to_create: Vec<PurchaseRequisitionRecord> = Vec::new();
    let mut seen_pr_parts: BTreeSet<String> = BTreeSet::new();
    for (new_part_id, qty_per, unit_opt, old_part_opt) in &new_or_replacement_parts {
        let part_key = new_part_id.as_str().to_string();
        if !seen_pr_parts.insert(part_key.clone()) {
            continue;
        }
        let item_opt = item_by_id.get(&part_key).copied();
        let is_bought = item_opt
            .map(|i| matches!(i.kind, ItemKind::Purchased | ItemKind::RawBarStock))
            .unwrap_or(true);
        if !is_bought {
            continue;
        }
        let from_wo = open_parent_wo_qty * *qty_per;
        let from_po = old_part_opt
            .as_deref()
            .and_then(|old_p| obsolete_po_open_qty_by_part.get(old_p).copied())
            .unwrap_or(Decimal::ZERO);
        let demand_qty = from_wo.max(from_po).max(*qty_per);
        if demand_qty <= Decimal::ZERO {
            continue;
        }
        let seq = db
            .next_sequence(&format!("PR-{}", company.as_str()))
            .map_err(map_erp_err_v2)?;
        let pr_id = format!("PR-{}-{seq:04}", today.format("%Y"));
        let unit = unit_opt
            .or_else(|| item_opt.map(|i| i.base_unit))
            .unwrap_or(Unit::Ea);
        let preferred_vendor_id = item_opt.and_then(|i| {
            i.plant_mrp
                .get(plant.as_str())
                .and_then(|m| m.preferred_vendor_id.clone())
                .or_else(|| {
                    i.plant_mrp
                        .values()
                        .find_map(|m| m.preferred_vendor_id.clone())
                })
        });
        let buyer = item_opt.and_then(|i| i.purchasing_group.clone());
        let estimated_unit_cost = item_opt
            .map(|i| i.standard_unit_cost_6dp)
            .filter(|c| *c > Decimal::ZERO);
        let desc = match old_part_opt {
            Some(old_p) => format!(
                "ECO {} replacement for {} ({} -> {})",
                eco.eco_id,
                old_p,
                eco.from_rev.as_str(),
                eco.to_rev.as_str()
            ),
            None => format!(
                "ECO {} newly added component ({} -> {})",
                eco.eco_id,
                eco.from_rev.as_str(),
                eco.to_rev.as_str()
            ),
        };
        prs_to_create.push(PurchaseRequisitionRecord {
            id: pr_id,
            company: company.clone(),
            plant_id: plant.clone(),
            item_id: new_part_id.clone(),
            qty: demand_qty,
            unit,
            needed_date: effective_date,
            source_planned_order_id: Some(format!("ECO:{}", eco.eco_id)),
            preferred_vendor_id,
            buyer,
            status: PurchaseRequisitionStatus::Open,
            converted_po_id: None,
            item_category: "stock".to_string(),
            description: Some(desc),
            expense_account: None,
            cost_center: None,
            work_order_id: None,
            estimated_unit_cost,
            currency: Some(currency.as_str().to_string()),
        });
    }

    // 2. Apply IMMUTABLE BOM/Routing revision bumps (preserving from_rev untouched, inserting new to_rev),
    //    update ItemRecord.revision, and persist auto-staged replacement PRs atomically in MasterStore.
    let mut updated_item_rev: Option<String> = None;
    let mut bom_lines_before: usize = 0;
    let mut bom_lines_after: usize = 0;
    let mut boms_updated: usize = 0;
    let mut routings_updated: usize = 0;
    let mut created_bom_ids: Vec<String> = Vec::new();
    let mut superseded_bom_ids: Vec<String> = Vec::new();
    let mut created_routing_ids: Vec<String> = Vec::new();
    let mut superseded_routing_ids: Vec<String> = Vec::new();
    let mut staged_prs: Vec<Value> = Vec::new();

    let company_files = db
        .list_tenant_files(&company, None)
        .map_err(map_erp_err_v2)?;
    let files_by_id: BTreeMap<&str, &TenantFileRow> = company_files
        .iter()
        .map(|f| (f.file_id.as_str(), f))
        .collect();
    let before_file_id_trimmed = eco
        .before_file_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut after_file_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ref fid) = eco.after_file_id {
        let trimmed = fid.trim();
        if !trimmed.is_empty()
            && before_file_id_trimmed.as_deref() != Some(trimmed)
            && files_by_id.get(trimmed).is_none_or(|row| {
                is_non_obsolete_file(row)
                    && !is_released_from_rev_file(row, eco.from_rev.as_str(), eco.to_rev.as_str())
            })
        {
            after_file_ids.insert(trimmed.to_string());
        }
    }
    for f in &company_files {
        let attached_to_eco = f.eco_id.as_deref() == Some(eco.eco_id.as_str())
            || (f
                .linked_entity_kind
                .as_deref()
                .is_some_and(|k| k.trim().eq_ignore_ascii_case("eco"))
                && f.linked_entity_id.as_deref() == Some(eco.eco_id.as_str()));
        let tagged_for_to_rev = f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
            && f.revision.as_deref().map(str::trim).is_some_and(|r| {
                !r.is_empty()
                    && r.eq_ignore_ascii_case(eco.to_rev.as_str())
                    && !r.eq_ignore_ascii_case(eco.from_rev.as_str())
            });
        if (attached_to_eco || tagged_for_to_rev)
            && before_file_id_trimmed.as_deref() != Some(f.file_id.as_str())
            && !f.pdm_state.eq_ignore_ascii_case("obsolete")
            && !f.pdm_state.eq_ignore_ascii_case("released")
        {
            after_file_ids.insert(f.file_id.clone());
        }
    }

    let resolved_after_cad: Option<(String, String)> = if bump_item_rev {
        let explicit = eco
            .after_file_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|fid| files_by_id.get(fid).copied())
            .filter(|row| is_valid_eco_target_cad_file(row, &eco));
        let chosen = explicit
            .or_else(|| {
                after_file_ids
                    .iter()
                    .filter_map(|fid| files_by_id.get(fid.as_str()).copied())
                    .filter(|row| is_valid_eco_target_cad_file(row, &eco))
                    .max_by(|a, b| a.created_at.cmp(&b.created_at).then(a.file_id.cmp(&b.file_id)))
            })
            .or_else(|| {
                company_files
                    .iter()
                    .filter(|row| {
                        is_valid_eco_target_cad_file(row, &eco)
                            && row.pdm_state.trim().eq_ignore_ascii_case("released")
                            && (row.eco_id.as_deref() == Some(eco.eco_id.as_str())
                                || (row.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
                                    && row.revision.as_deref().map(str::trim).is_some_and(|r| {
                                        !r.is_empty()
                                            && r.eq_ignore_ascii_case(eco.to_rev.as_str())
                                            && !r.eq_ignore_ascii_case(eco.from_rev.as_str())
                                    })))
                    })
                    .max_by(|a, b| a.created_at.cmp(&b.created_at).then(a.file_id.cmp(&b.file_id)))
            });
        chosen.map(|r| (r.file_id.clone(), r.sha256.clone()))
    } else {
        None
    };

    let prev_day = effective_date.pred_opt().unwrap_or(effective_date);
    db.with_writer_tx(|tx| {
        if bump_item_rev
            && let Some(mut item_stored) =
                MasterStore::get::<ItemRecord>(tx, eco.part_id.as_str())?
        {
            if let Some((ref cad_fid, ref sha)) = resolved_after_cad {
                item_stored.data.cad_file = Some(cad_fid.clone());
                item_stored.data.cad_digest = Some(sha.clone());
            }
            item_stored.data.revision = Some(eco.to_rev.clone());
            let _ = MasterStore::update(tx, &item_stored.data, item_stored.version)?;
            updated_item_rev = Some(eco.to_rev.as_str().to_string());
        }

        let exact_from_boms: Vec<&BomRecord> = boms
            .iter()
            .filter(|b| {
                b.parent_item_id == eco.part_id
                    && b.revision.as_str().eq_ignore_ascii_case(eco.from_rev.as_str())
            })
            .collect();
        let source_boms: Vec<&BomRecord> = if !exact_from_boms.is_empty() {
            exact_from_boms
        } else {
            select_active_bom_for_eco(&boms, &eco)
                .filter(|b| !b.revision.as_str().eq_ignore_ascii_case(eco.to_rev.as_str()))
                .into_iter()
                .collect()
        };

        let mut matched_any_bom = false;
        let should_version_bom = bump_item_rev || !effective_bom_changes.is_empty();
        for b in source_boms {
            if let Some(mut stored) = MasterStore::get::<BomRecord>(tx, &b.id)? {
                matched_any_bom = true;
                bom_lines_before += stored.data.lines.len();
                if should_version_bom {
                    // NEVER overwrite `from_rev` lines or revision in place!
                    // Keep `from_rev` immutable and only close its effectivity end-date (`valid_to`).
                    let mut new_lines = stored.data.lines.clone();
                    if !effective_bom_changes.is_empty() {
                        apply_eco_bom_changes_to_lines(
                            &mut new_lines,
                            &effective_bom_changes,
                            effective_date,
                            has_explicit_datuv,
                        );
                    }
                    if stored.data.valid_to.is_none() {
                        stored.data.valid_to = Some(prev_day);
                        let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                    }
                    superseded_bom_ids.push(stored.data.id.clone());

                    let mut new_bom_id =
                        format!("BOM-{}-REV-{}", eco.part_id.as_str(), eco.to_rev.as_str());
                    let mut suffix = 2u32;
                    while MasterStore::get::<BomRecord>(tx, &new_bom_id)?.is_some() {
                        new_bom_id = format!(
                            "BOM-{}-REV-{}-{}",
                            eco.part_id.as_str(),
                            eco.to_rev.as_str(),
                            suffix
                        );
                        suffix += 1;
                    }
                    bom_lines_after += new_lines.len();
                    let new_bom = BomRecord {
                        id: new_bom_id.clone(),
                        company: stored.data.company.clone(),
                        plant_id: stored.data.plant_id.clone(),
                        parent_item_id: stored.data.parent_item_id.clone(),
                        revision: eco.to_rev.clone(),
                        alt_bom: stored.data.alt_bom.clone(),
                        valid_from: Some(effective_date),
                        valid_to: None,
                        base_qty: stored.data.base_qty,
                        lines: new_lines,
                    };
                    let _ = MasterStore::create(tx, &new_bom)?;
                    created_bom_ids.push(new_bom_id);
                    boms_updated += 1;
                } else {
                    bom_lines_after += stored.data.lines.len();
                }
            }
        }
        if !matched_any_bom && !effective_bom_changes.is_empty() {
            let mut lines = Vec::new();
            apply_eco_bom_changes_to_lines(
                &mut lines,
                &effective_bom_changes,
                effective_date,
                has_explicit_datuv,
            );
            if !lines.is_empty() {
                bom_lines_after = lines.len();
                let mut new_bom_id =
                    format!("BOM-{}-REV-{}", eco.part_id.as_str(), eco.to_rev.as_str());
                let mut suffix = 2u32;
                while MasterStore::get::<BomRecord>(tx, &new_bom_id)?.is_some() {
                    new_bom_id = format!(
                        "BOM-{}-REV-{}-{}",
                        eco.part_id.as_str(),
                        eco.to_rev.as_str(),
                        suffix
                    );
                    suffix += 1;
                }
                let new_bom = BomRecord {
                    id: new_bom_id.clone(),
                    company: company.clone(),
                    plant_id: plant.clone(),
                    parent_item_id: eco.part_id.clone(),
                    revision: eco.to_rev.clone(),
                    alt_bom: "01".to_string(),
                    valid_from: Some(effective_date),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines,
                };
                let _ = MasterStore::create(tx, &new_bom)?;
                created_bom_ids.push(new_bom_id);
                boms_updated += 1;
            }
        }

        let exact_from_routings: Vec<&RoutingRecord> = routings
            .iter()
            .filter(|rt| {
                rt.item_id == eco.part_id
                    && rt.revision.as_str().eq_ignore_ascii_case(eco.from_rev.as_str())
            })
            .collect();
        let source_routings: Vec<&RoutingRecord> = if !exact_from_routings.is_empty() {
            exact_from_routings
        } else {
            routings
                .iter()
                .filter(|rt| {
                    rt.item_id == eco.part_id
                        && !rt.revision.as_str().eq_ignore_ascii_case(eco.to_rev.as_str())
                })
                .max_by(|a, b| {
                    a.revision
                        .as_str()
                        .cmp(b.revision.as_str())
                        .then(a.id.cmp(&b.id))
                })
                .into_iter()
                .collect()
        };

        let mut matched_any_routing = false;
        let should_version_routing = bump_item_rev || !effective_routing_changes.is_empty();
        for rt in source_routings {
            if let Some(stored) = MasterStore::get::<RoutingRecord>(tx, &rt.id)? {
                matched_any_routing = true;
                if should_version_routing {
                    let mut new_ops = stored.data.ops.clone();
                    if !effective_routing_changes.is_empty() {
                        apply_eco_routing_changes_to_ops(&mut new_ops, &effective_routing_changes);
                    }
                    superseded_routing_ids.push(stored.data.id.clone());

                    let mut new_rt_id =
                        format!("RT-{}-REV-{}", eco.part_id.as_str(), eco.to_rev.as_str());
                    let mut suffix = 2u32;
                    while MasterStore::get::<RoutingRecord>(tx, &new_rt_id)?.is_some() {
                        new_rt_id = format!(
                            "RT-{}-REV-{}-{}",
                            eco.part_id.as_str(),
                            eco.to_rev.as_str(),
                            suffix
                        );
                        suffix += 1;
                    }
                    let new_rt = RoutingRecord {
                        id: new_rt_id.clone(),
                        company: stored.data.company.clone(),
                        plant_id: stored.data.plant_id.clone(),
                        item_id: stored.data.item_id.clone(),
                        revision: eco.to_rev.clone(),
                        ops: new_ops,
                    };
                    let _ = MasterStore::create(tx, &new_rt)?;
                    created_routing_ids.push(new_rt_id);
                    routings_updated += 1;
                }
            }
        }
        if !matched_any_routing && !effective_routing_changes.is_empty() {
            let mut ops = Vec::new();
            apply_eco_routing_changes_to_ops(&mut ops, &effective_routing_changes);
            if !ops.is_empty() {
                let mut new_rt_id =
                    format!("RT-{}-REV-{}", eco.part_id.as_str(), eco.to_rev.as_str());
                let mut suffix = 2u32;
                while MasterStore::get::<RoutingRecord>(tx, &new_rt_id)?.is_some() {
                    new_rt_id = format!(
                        "RT-{}-REV-{}-{}",
                        eco.part_id.as_str(),
                        eco.to_rev.as_str(),
                        suffix
                    );
                    suffix += 1;
                }
                let new_rt = RoutingRecord {
                    id: new_rt_id.clone(),
                    company: company.clone(),
                    plant_id: plant.clone(),
                    item_id: eco.part_id.clone(),
                    revision: eco.to_rev.clone(),
                    ops,
                };
                let _ = MasterStore::create(tx, &new_rt)?;
                created_routing_ids.push(new_rt_id);
                routings_updated += 1;
            }
        }

        for pr in &prs_to_create {
            let _ = MasterStore::create(tx, pr)?;
            staged_prs.push(json!({
                "pr_id": pr.id,
                "part_id": pr.item_id.as_str(),
                "qty": pr.qty.to_string(),
                "unit": pr.unit,
                "needed_date": pr.needed_date.to_string(),
                "preferred_vendor_id": pr.preferred_vendor_id.as_ref().map(|v| v.as_str()),
                "status": pr.status.as_str(),
                "description": pr.description,
            }));
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    // 3. Atomically transition linked PDM Vault files:
    //    - `after_file_id` & proposed ECO files -> `released` (with `revision = to_rev`)
    //    - `before_file_id` & superseded released `from_rev` files -> `obsolete`
    let mut replacement_kinds: BTreeSet<VaultFileKind> = BTreeSet::new();
    for fid in &after_file_ids {
        if let Some(row) = files_by_id.get(fid.as_str())
            && is_non_obsolete_file(row)
        {
            replacement_kinds.insert(classify_vault_file_kind(row));
        }
    }
    for f in &company_files {
        if is_non_obsolete_file(f)
            && f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
            && f.revision.as_deref().map(str::trim).is_some_and(|r| {
                !r.is_empty()
                    && r.eq_ignore_ascii_case(eco.to_rev.as_str())
                    && !r.eq_ignore_ascii_case(eco.from_rev.as_str())
            })
        {
            replacement_kinds.insert(classify_vault_file_kind(f));
        }
    }

    let mut before_file_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(ref fid) = eco.before_file_id {
        let trimmed = fid.trim();
        if !trimmed.is_empty()
            && !after_file_ids.contains(trimmed)
            && let Some(before_row) = files_by_id.get(trimmed)
            && replacement_kinds.contains(&classify_vault_file_kind(before_row))
        {
            before_file_ids.insert(trimmed.to_string());
        }
    }
    for f in &company_files {
        if after_file_ids.contains(&f.file_id)
            && let Some(ref sup) = f.supersedes_file_id
            && !after_file_ids.contains(sup)
            && let Some(sup_row) = files_by_id.get(sup.as_str())
            && classify_vault_file_kind(sup_row) == classify_vault_file_kind(f)
        {
            before_file_ids.insert(sup.clone());
        }
        if !after_file_ids.contains(&f.file_id)
            && f.linked_entity_id.as_deref() == Some(eco.part_id.as_str())
            && f.pdm_state.eq_ignore_ascii_case("released")
            && f.revision
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(eco.from_rev.as_str()))
            && replacement_kinds.contains(&classify_vault_file_kind(f))
        {
            before_file_ids.insert(f.file_id.clone());
        }
    }

    let mut released_file_ids: Vec<String> = Vec::new();
    let mut obsoleted_file_ids: Vec<String> = Vec::new();
    let mut pdm_audit_events: Vec<EventEnvelope> = Vec::new();

    for fid in &after_file_ids {
        if let Ok(row) = load_tenant_file_row(&db, &company, fid) {
            if !is_non_obsolete_file(&row)
                || before_file_id_trimmed.as_deref() == Some(row.file_id.as_str())
                || is_released_from_rev_file(&row, eco.from_rev.as_str(), eco.to_rev.as_str())
            {
                continue;
            }
            let prev_state = row.pdm_state.clone();
            if db
                .update_file_pdm_fields(
                    fid,
                    &FilePdmFieldsUpdate {
                        pdm_state: Some("released".to_string()),
                        revision: Some(Some(eco.to_rev.as_str().to_string())),
                        checked_out_by: Some(None),
                        checked_out_at: Some(None),
                        eco_id: Some(Some(eco.eco_id.clone())),
                        ..Default::default()
                    },
                )
                .map_err(map_erp_err_v2)?
                .is_some()
            {
                released_file_ids.push(fid.clone());
                pdm_audit_events.push(EventEnvelope::new(
                    company.clone(),
                    None,
                    &principal.actor.id,
                    CAD_WRITER_ID,
                    "file",
                    fid,
                    "files.transitioned",
                    json!({
                        "file_id": fid,
                        "previous_state": prev_state,
                        "pdm_state": "released",
                        "revision": eco.to_rev.as_str(),
                        "eco_id": eco.eco_id,
                        "reason": "auto_released_on_eco_implement",
                    }),
                ));
            }
        }
    }

    for fid in &before_file_ids {
        if let Ok(row) = load_tenant_file_row(&db, &company, fid)
            && !row.pdm_state.eq_ignore_ascii_case("obsolete")
        {
            let prev_state = row.pdm_state.clone();
            if db
                .update_file_pdm_fields(
                    fid,
                    &FilePdmFieldsUpdate {
                        pdm_state: Some("obsolete".to_string()),
                        checked_out_by: Some(None),
                        checked_out_at: Some(None),
                        ..Default::default()
                    },
                )
                .map_err(map_erp_err_v2)?
                .is_some()
            {
                obsoleted_file_ids.push(fid.clone());
                pdm_audit_events.push(EventEnvelope::new(
                    company.clone(),
                    None,
                    &principal.actor.id,
                    CAD_WRITER_ID,
                    "file",
                    fid,
                    "files.transitioned",
                    json!({
                        "file_id": fid,
                        "previous_state": prev_state,
                        "pdm_state": "obsolete",
                        "superseded_by_eco_id": eco.eco_id,
                        "reason": "auto_obsoleted_on_eco_implement",
                    }),
                ));
            }
        }
    }

    eco.status = "implemented".to_string();
    eco.held_work_orders = held_work_orders.clone();
    eco.stale_nc_programs = stale_nc_programs.clone();
    eco.bom_changes = effective_bom_changes;
    eco.routing_changes = effective_routing_changes;

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))
        .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &principal.actor.id,
        CAD_WRITER_ID,
        "eco",
        &eco.eco_id,
        "eco.implemented",
        json!({
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "from_rev": eco.from_rev.as_str(),
            "to_rev": eco.to_rev.as_str(),
            "effective_date": effective_date.to_string(),
            "held_work_orders": held_work_orders,
            "stale_nc_programs": stale_nc_programs,
            "updated_item_rev": updated_item_rev,
            "bom_lines_before": bom_lines_before,
            "bom_lines_after": bom_lines_after,
            "boms_updated": boms_updated,
            "routings_updated": routings_updated,
            "created_bom_ids": created_bom_ids,
            "superseded_bom_ids": superseded_bom_ids,
            "created_routing_ids": created_routing_ids,
            "superseded_routing_ids": superseded_routing_ids,
            "released_file_ids": released_file_ids,
            "obsoleted_file_ids": obsoleted_file_ids,
            "obsolete_po_alerts": obsolete_po_alerts,
            "staged_prs": staged_prs,
            "wip_cutover_warnings": wip_cutover_warnings,
        }),
    );
    pdm_audit_events.push(ev);
    db.append(&pdm_audit_events).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eco.implemented",
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "held_work_orders": held_work_orders,
            "stale_nc_programs": stale_nc_programs,
            "bom_lines_before": bom_lines_before,
            "bom_lines_after": bom_lines_after,
            "routings_updated": routings_updated,
            "released_file_ids": released_file_ids,
            "obsoleted_file_ids": obsoleted_file_ids,
            "obsolete_po_alerts_count": obsolete_po_alerts.len(),
            "staged_prs_count": staged_prs.len(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "eco": eco,
        "held_work_orders": held_work_orders,
        "stale_nc_programs": stale_nc_programs,
        "updated_item_rev": updated_item_rev,
        "bom_lines_before": bom_lines_before,
        "bom_lines_after": bom_lines_after,
        "boms_updated": boms_updated,
        "routings_updated": routings_updated,
        "created_bom_ids": created_bom_ids,
        "superseded_bom_ids": superseded_bom_ids,
        "created_routing_ids": created_routing_ids,
        "superseded_routing_ids": superseded_routing_ids,
        "released_file_ids": released_file_ids,
        "obsoleted_file_ids": obsoleted_file_ids,
        "obsolete_po_alerts": obsolete_po_alerts,
        "staged_prs": staged_prs,
        "wip_cutover_warnings": wip_cutover_warnings,
        "effective_date": effective_date.to_string(),
        "blast_radius": blast_report,
    }))
}

// ============================================================================
// 11. Engineer-to-Order (ETO) Projects & Progressive BOM Maturity Gates (`/eto/projects`)
// ============================================================================

fn parse_wbs_phase(raw: &str) -> Result<WbsPhase, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "engineering" | "eng" => Ok(WbsPhase::Engineering),
        "long_lead_procurement" | "procurement" | "long_lead" => Ok(WbsPhase::LongLeadProcurement),
        "fabrication" | "manufacturing" | "fab" => Ok(WbsPhase::Fabrication),
        "factory_acceptance_test" | "fat" | "testing" => Ok(WbsPhase::FactoryAcceptanceTest),
        "commissioning" | "install" | "delivery" => Ok(WbsPhase::Commissioning),
        other => Err(ApiV2Err::validation(format!(
            "invalid ETO WBS phase '{other}'; expected engineering, long_lead_procurement, fabrication, factory_acceptance_test, or commissioning"
        ))),
    }
}

fn parse_wbs_status(raw: &str) -> Result<WbsStatus, ApiV2Err> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "planned" => Ok(WbsStatus::Planned),
        "released" => Ok(WbsStatus::Released),
        "in_progress" | "active" => Ok(WbsStatus::InProgress),
        "completed" | "complete" | "done" => Ok(WbsStatus::Completed),
        "closed" => Ok(WbsStatus::Closed),
        other => Err(ApiV2Err::validation(format!(
            "invalid WBS status '{other}'; expected planned, released, in_progress, completed, or closed"
        ))),
    }
}

fn parse_bom_line_maturity(raw: Option<&str>) -> Result<BomLineMaturity, ApiV2Err> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(BomLineMaturity::DraftEngineering),
        Some(s) => match s.to_ascii_lowercase().as_str() {
            "draft_engineering" | "draft" => Ok(BomLineMaturity::DraftEngineering),
            "provisional_long_lead" | "provisional" | "long_lead" => {
                Ok(BomLineMaturity::ProvisionalLongLead)
            }
            "engineered_frozen" | "frozen" => Ok(BomLineMaturity::EngineeredFrozen),
            "superseded" => Ok(BomLineMaturity::Superseded),
            other => Err(ApiV2Err::validation(format!(
                "invalid progressive BOM line maturity '{other}'"
            ))),
        },
    }
}

fn serialize_eto_project(project: &EtoProject, as_of: NaiveDate) -> Value {
    let ev = project.earned_value(as_of);
    let elements: Vec<&WbsElement> = project.elements.values().collect();
    let frozen_lines = project
        .progressive_bom
        .lines
        .iter()
        .filter(|l| l.maturity == BomLineMaturity::EngineeredFrozen)
        .count();
    let provisional_lines = project
        .progressive_bom
        .lines
        .iter()
        .filter(|l| l.maturity == BomLineMaturity::ProvisionalLongLead)
        .count();
    let draft_lines = project
        .progressive_bom
        .lines
        .iter()
        .filter(|l| l.maturity == BomLineMaturity::DraftEngineering)
        .count();
    json!({
        "id": project.id,
        "project_id": project.id,
        "root_wbs": project.root_wbs,
        "name": project.name,
        "company": project.company.as_str(),
        "plant": project.plant.as_str(),
        "customer_id": project.customer_id,
        "currency": project.currency,
        "contract_value": project.contract_value.to_string(),
        "status": project.status,
        "planned_start": project.planned_start.to_string(),
        "planned_finish": project.planned_finish.to_string(),
        "git_commit": project.git_commit,
        "elements": elements,
        "milestones": project.milestones,
        "progressive_bom": project.progressive_bom,
        "bom_maturity_summary": {
            "total_lines": project.progressive_bom.lines.len(),
            "draft_engineering": draft_lines,
            "provisional_long_lead": provisional_lines,
            "engineered_frozen": frozen_lines,
            "is_fully_frozen": project.progressive_bom.is_fully_frozen(),
        },
        "earned_value": ev,
    })
}

fn load_company_eto_projects(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<EtoProject>, ApiV2Err> {
    let created_events = db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("wbs".to_string()),
            event_type: Some("wbs.created".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut seen = BTreeSet::new();
    let mut projects = Vec::new();
    for ev in created_events {
        if seen.insert(ev.aggregate_id.clone())
            && let Ok(proj) = EtoProject::replay_from_store_for_company(
                db,
                company,
                &WbsId::new(&ev.aggregate_id),
            )
        {
            projects.push(proj);
        }
    }
    Ok(projects)
}

#[derive(Debug, Deserialize)]
struct CreateEtoWbsInput {
    id: String,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    code: Option<String>,
    name: String,
    #[serde(default = "default_eng_phase_str")]
    phase: String,
    #[serde(default)]
    planned_start: Option<String>,
    #[serde(default)]
    planned_finish: Option<String>,
    #[serde(default)]
    planned_budget: Option<String>,
}

fn default_eng_phase_str() -> String {
    "engineering".to_string()
}

#[derive(Debug, Deserialize)]
struct CreateEtoBomLineInput {
    #[serde(default)]
    line_no: Option<u32>,
    part_id: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    qty: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    unit_estimated_cost: Option<String>,
    #[serde(default)]
    lead_days: Option<u32>,
    #[serde(default)]
    maturity: Option<String>,
    #[serde(default)]
    storage_location: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CreateEtoProjectBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    plant: Option<String>,
    #[serde(default, alias = "id")]
    project_id: Option<String>,
    #[serde(default)]
    root_wbs: Option<String>,
    name: String,
    #[serde(default)]
    customer_id: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    contract_value: Option<String>,
    #[serde(default)]
    planned_start: Option<String>,
    #[serde(default)]
    planned_finish: Option<String>,
    #[serde(default)]
    elements: Vec<CreateEtoWbsInput>,
    #[serde(default)]
    progressive_bom_lines: Vec<CreateEtoBomLineInput>,
    #[serde(default)]
    git_commit: Option<String>,
}

async fn get_eto_projects(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<CompanyOnlyQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let today = Utc::now().date_naive();
    let projects: Vec<Value> = load_company_eto_projects(&db, &company)?
        .into_iter()
        .map(|p| serialize_eto_project(&p, today))
        .collect();

    ok_v2(json!({
        "company": company.as_str(),
        "projects": projects,
    }))
}

async fn post_eto_project(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: CreateEtoProjectBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant = resolve_default_plant(&db, &company, req.plant.as_deref())?;
    enforce_tenant_write(&principal, &company, Some(&plant), Permission::WriteDraft)?;

    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiV2Err::validation("ETO project name must not be empty"));
    }

    let project_id = match req
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db
                .next_sequence(&format!("ETO-{}", company.as_str()))
                .map_err(map_erp_err_v2)?;
            format!("ETO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };
    let root_wbs_id = WbsId::new(
        req.root_wbs
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("WBS-{project_id}")),
    );
    let customer_id = CustomerId::new(
        req.customer_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("CUST-ETO"),
    );
    let base_currency = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?
                .map(|c| c.data.base_currency))
        })
        .map_err(map_erp_err_v2)?
        .unwrap_or(Currency::USD);
    let currency = match req.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => Currency::new(c).map_err(map_erp_err_v2)?,
        None => base_currency,
    };
    let contract_value =
        parse_opt_decimal(req.contract_value.as_deref(), "contract_value")?.unwrap_or(Decimal::ZERO);
    let today = Utc::now().date_naive();
    let planned_start =
        parse_opt_naive_date(req.planned_start.as_deref(), "planned_start")?.unwrap_or(today);
    let planned_finish = parse_opt_naive_date(req.planned_finish.as_deref(), "planned_finish")?
        .unwrap_or_else(|| planned_start + Duration::days(90));

    let elements: Vec<WbsElement> = if req.elements.is_empty() {
        let phase_budget = if contract_value > Decimal::ZERO {
            (contract_value / Decimal::from(5)).round_dp(2)
        } else {
            Decimal::ZERO
        };
        vec![
            WbsElement::new(
                root_wbs_id.clone(),
                None,
                "1.0",
                name.to_string(),
                WbsPhase::Engineering,
                planned_start,
                planned_finish,
                Decimal::ZERO,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-ENG", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.1",
                "Engineering & CAD Design",
                WbsPhase::Engineering,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-PROC", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.2",
                "Long-Lead Procurement",
                WbsPhase::LongLeadProcurement,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-FAB", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.3",
                "Fabrication & Assembly",
                WbsPhase::Fabrication,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-FAT", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.4",
                "Factory Acceptance Test (FAT)",
                WbsPhase::FactoryAcceptanceTest,
                planned_start,
                planned_finish,
                phase_budget,
            ),
            WbsElement::new(
                WbsId::new(format!("{}-COMM", root_wbs_id.as_str())),
                Some(root_wbs_id.clone()),
                "1.5",
                "Commissioning & Handover",
                WbsPhase::Commissioning,
                planned_start,
                planned_finish,
                phase_budget,
            ),
        ]
    } else {
        let mut parsed = Vec::with_capacity(req.elements.len());
        for (idx, el) in req.elements.into_iter().enumerate() {
            let phase = parse_wbs_phase(&el.phase)?;
            let ps = parse_opt_naive_date(el.planned_start.as_deref(), "element.planned_start")?
                .unwrap_or(planned_start);
            let pf = parse_opt_naive_date(el.planned_finish.as_deref(), "element.planned_finish")?
                .unwrap_or(planned_finish);
            let budget = parse_opt_decimal(el.planned_budget.as_deref(), "element.planned_budget")?
                .unwrap_or(Decimal::ZERO);
            parsed.push(WbsElement::new(
                WbsId::new(el.id.trim()),
                el.parent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(WbsId::new),
                el.code
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("1.{}", idx + 1)),
                el.name.trim().to_string(),
                phase,
                ps,
                pf,
                budget,
            ));
        }
        parsed
    };

    let mut progressive_bom = if req.progressive_bom_lines.is_empty() {
        empty_progressive_bom(&project_id)
    } else {
        ProgressiveBom::new(&project_id, Revision::new("01"))
    };
    let default_bom_wbs = elements
        .iter()
        .find(|e| e.phase == WbsPhase::LongLeadProcurement)
        .or_else(|| elements.first())
        .map(|e| e.id.clone())
        .unwrap_or_else(|| root_wbs_id.clone());

    for (idx, bl) in req.progressive_bom_lines.into_iter().enumerate() {
        let line_no = bl.line_no.unwrap_or((idx as u32) + 1);
        let qty_val = parse_opt_decimal(bl.qty.as_deref(), "progressive_bom_lines.qty")?
            .unwrap_or(Decimal::ONE);
        let unit = match bl.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => Unit::parse(u).map_err(map_erp_err_v2)?,
            None => Unit::Ea,
        };
        let unit_cost = parse_opt_decimal(
            bl.unit_estimated_cost.as_deref(),
            "progressive_bom_lines.unit_estimated_cost",
        )?
        .unwrap_or(Decimal::ZERO);
        let maturity = parse_bom_line_maturity(bl.maturity.as_deref())?;
        let line_wbs = bl
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new)
            .unwrap_or_else(|| default_bom_wbs.clone());
        let mut line = ProgressiveBomLine::new(
            line_no,
            PartId::new(bl.part_id.trim()),
            bl.description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(bl.part_id.trim()),
            line_wbs,
            Qty::new(qty_val, unit),
            unit_cost,
            bl.lead_days.unwrap_or(14),
            maturity,
        );
        if let Some(sloc) = bl
            .storage_location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line = line.with_storage_location(StorageLocation::new(sloc));
        }
        progressive_bom.add_line(line).map_err(map_erp_err_v2)?;
    }

    let project = EtoProject::create(
        CreateEtoProjectInput {
            id: project_id.clone(),
            root_wbs: root_wbs_id,
            name: name.to_string(),
            company: company.clone(),
            plant,
            customer_id,
            currency,
            functional_currency: base_currency,
            fx_rate_to_functional: Decimal::ONE,
            contract_value,
            planned_start,
            planned_finish,
            elements,
            milestones: Vec::new(),
            progressive_bom,
            git_commit: req.git_commit,
        },
        &principal.actor,
        db.as_ref(),
        CAD_WRITER_ID,
    )
    .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eto.project_created",
            "company": company.as_str(),
            "project_id": project.id,
            "root_wbs": project.root_wbs,
            "actor": principal.user_id,
        }),
    );

    created_v2(json!({
        "project": serialize_eto_project(&project, today),
    }))
}

#[derive(Debug, Deserialize)]
struct EtoPhaseTransitionBody {
    #[serde(default)]
    company: Option<String>,
    #[serde(default)]
    wbs_id: Option<String>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    percent_complete: Option<String>,
    #[serde(default)]
    as_of: Option<String>,
    #[serde(default)]
    bom_action: Option<String>,
    #[serde(default)]
    git_commit: Option<String>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    line_nos: Vec<u32>,
}

async fn post_eto_project_phase(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, project_or_wbs_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: EtoPhaseTransitionBody = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let mut project = load_company_eto_projects(&db, &company)?
        .into_iter()
        .find(|p| p.id == project_or_wbs_id || p.root_wbs.as_str() == project_or_wbs_id)
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("ETO project '{project_or_wbs_id}' not found"))
        })?;

    let today = Utc::now().date_naive();
    let as_of = parse_opt_naive_date(req.as_of.as_deref(), "as_of")?.unwrap_or(today);

    let mut bom_frozen = false;
    if req
        .bom_action
        .as_deref()
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("freeze_bom"))
    {
        let commit = req
            .git_commit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("freeze-manual");
        let rev = req
            .revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Revision::new)
            .unwrap_or_else(|| Revision::new(bump_revision_label(Some(project.progressive_bom.revision.as_str()))));
        let line_slice = if req.line_nos.is_empty() {
            None
        } else {
            Some(req.line_nos.as_slice())
        };
        let _ = freeze_progressive_bom(
            &mut project,
            rev,
            commit,
            line_slice,
            &[],
            &principal.actor,
            db.as_ref(),
            CAD_WRITER_ID,
        )
        .map_err(map_erp_err_v2)?;
        bom_frozen = true;
    }

    let mut updated_wbs_id: Option<String> = None;
    let target_wbs = if let Some(wid) = req
        .wbs_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(WbsId::new(wid))
    } else if let Some(phase_str) = req
        .phase
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let phase = parse_wbs_phase(phase_str)?;
        project
            .elements
            .values()
            .find(|e| e.phase == phase && e.parent_id.is_some())
            .or_else(|| project.elements.values().find(|e| e.phase == phase))
            .map(|e| e.id.clone())
    } else {
        None
    };

    if let Some(wbs_id) = target_wbs {
        let existing_el = project
            .elements
            .get(&wbs_id)
            .ok_or_else(|| ApiV2Err::not_found(format!("WBS element '{wbs_id}' not found")))?;
        let new_status = match req.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => parse_wbs_status(s)?,
            None => WbsStatus::InProgress,
        };
        let pct = match parse_opt_decimal(req.percent_complete.as_deref(), "percent_complete")? {
            Some(p) => p,
            None => match new_status {
                WbsStatus::Completed | WbsStatus::Closed => Decimal::from(100),
                WbsStatus::Planned => Decimal::ZERO,
                _ => existing_el.percent_complete,
            },
        };
        let _ = project
            .update_wbs_progress(
                &wbs_id,
                pct,
                new_status,
                as_of,
                &principal.actor,
                db.as_ref(),
                CAD_WRITER_ID,
            )
            .map_err(map_erp_err_v2)?;
        updated_wbs_id = Some(wbs_id.as_str().to_string());
    } else if !bom_frozen {
        return Err(ApiV2Err::validation(
            "supply 'wbs_id' or 'phase' (or 'bom_action': 'freeze_bom') to update an ETO project phase",
        ));
    }

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "eto.phase_updated",
            "company": company.as_str(),
            "project_id": project.id,
            "updated_wbs_id": updated_wbs_id,
            "bom_frozen": bom_frozen,
            "actor": principal.user_id,
        }),
    );

    ok_v2(json!({
        "project": serialize_eto_project(&project, as_of),
        "updated_wbs_id": updated_wbs_id,
        "bom_frozen": bom_frozen,
    }))
}

/// Extension router hook populated by Wave 2 (`BE-W2-C`) & Round 2 (`R2-1D`) for `/files/*`,
/// `/cad/*`, `/ecm/*`, and `/eto/projects` routes.
pub fn extra_router() -> axum::Router<Arc<V2State>> {
    axum::Router::new()
        // File vault + SolidWorks PDM lifecycle + 2D Drawing Balloons
        .route(
            "/tenants/{tenant}/files",
            get(get_tenant_files).post(post_tenant_file),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}",
            get(get_tenant_file_download),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/checkout",
            post(post_file_checkout),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/checkin",
            post(post_file_checkin),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/undo-checkout",
            post(post_file_undo_checkout),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/force-unlock",
            post(post_file_force_unlock),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/references",
            get(get_file_references),
        )
        .route(
            "/tenants/{tenant}/cad/files/{file_id}/undo-checkout",
            post(post_file_undo_checkout),
        )
        .route(
            "/tenants/{tenant}/cad/files/{file_id}/force-unlock",
            post(post_file_force_unlock),
        )
        .route(
            "/tenants/{tenant}/cad/files/{file_id}/references",
            get(get_file_references),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/revise",
            post(post_file_revise),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/transition",
            post(post_file_transition),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/history",
            get(get_file_history),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/balloons",
            get(get_file_balloons).post(post_file_balloon),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/balloons/{balloon_id}",
            delete(delete_file_balloon),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/redlines",
            get(get_file_redlines).post(post_file_redline),
        )
        .route(
            "/tenants/{tenant}/files/{file_id}/redlines/{redline_id}",
            patch(patch_file_redline).delete(delete_file_redline),
        )
        .route(
            "/tenants/{tenant}/cad/drawings/compare",
            get(get_cad_drawings_compare),
        )
        // 3D Models, Fit, Clash Scan, Persisted Fit Rules/Runs, Print & Stock Overlay
        .route(
            "/tenants/{tenant}/cad/models/{file_id}",
            get(get_cad_model_mesh),
        )
        .route("/tenants/{tenant}/cad/fit", post(post_cad_fit))
        .route("/tenants/{tenant}/cad/clash-scan", post(post_cad_clash_scan))
        .route(
            "/tenants/{tenant}/cad/fit-rules",
            get(get_cad_fit_rules).post(post_cad_fit_rule),
        )
        .route(
            "/tenants/{tenant}/cad/fit-rules/run",
            post(post_cad_fit_rules_run),
        )
        .route(
            "/tenants/{tenant}/cad/fit-rules/{rule_id}",
            delete(delete_cad_fit_rule),
        )
        .route("/tenants/{tenant}/cad/fit-runs", get(get_cad_fit_runs))
        .route("/tenants/{tenant}/cad/print", post(post_cad_print))
        .route(
            "/tenants/{tenant}/cad/materials-stock-overlay",
            get(get_cad_materials_stock_overlay),
        )
        // ECM ECO Workflows, Lifecycle, CCB Sign-offs, Checklists, Comments & Push to WOs
        .route(
            "/tenants/{tenant}/ecm/workflows",
            get(get_ecm_workflows).post(post_ecm_workflow),
        )
        .route(
            "/tenants/{tenant}/ecm/workflows/audit",
            get(get_ecm_workflows_audit),
        )
        .route(
            "/tenants/{tenant}/ecm/workflows/{workflow_id}",
            put(put_ecm_workflow).delete(delete_ecm_workflow),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos",
            get(get_ecm_ecos).post(post_ecm_eco),
        )
        .route("/tenants/{tenant}/ecm/ecos/{id}", patch(patch_ecm_eco))
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/detail",
            get(get_ecm_eco_detail),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/submit",
            post(post_ecm_eco_submit),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/approve",
            post(post_ecm_eco_approve),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/reject",
            post(post_ecm_eco_reject),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/request-changes",
            post(post_ecm_eco_request_changes),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/implement",
            post(post_ecm_eco_implement),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/signoff",
            post(post_ecm_eco_signoff),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/checklist/{item_id}",
            patch(patch_ecm_eco_checklist_item),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/comments",
            get(get_ecm_eco_comments).post(post_ecm_eco_comment),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/push-work-orders",
            post(post_ecm_eco_push_work_orders),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/link-sales-order",
            post(post_ecm_eco_link_sales_order),
        )
        .route(
            "/tenants/{tenant}/ecm/ecos/{id}/special-order-impact",
            get(get_ecm_eco_special_order_impact),
        )
        // ETO Projects & Progressive BOM Maturity Gates
        .route(
            "/tenants/{tenant}/eto/projects",
            get(get_eto_projects).post(post_eto_project),
        )
        .route(
            "/tenants/{tenant}/eto/projects/{id}/phase",
            post(post_eto_project_phase),
        )
}

#[cfg(test)]
mod print_cost_tests {
    use super::*;

    #[test]
    fn cad_print_body_deserializes_rate_aliases_and_parts_per_bed() {
        let body: CadPrintBody = serde_json::from_value(json!({
            "material": "ASA",
            "filament_usd_per_kg": 42.5,
            "machine_cost_per_hr": 3.25,
            "parts_per_bed": 6
        }))
        .unwrap();
        assert_eq!(body.filament_cost_per_kg, Some(42.5));
        assert_eq!(body.machine_rate_per_hr, Some(3.25));
        assert_eq!(body.parts_per_bed, Some(6));
    }

    #[test]
    fn print_cost_breakdown_conserves_cents_exactly_and_batches_bed_time() {
        // Rounding edge case: raw material 1.004 + raw machine 2.004 = 3.008 would drift 1 cent
        // if rounded independently; cent-first arithmetic keeps material + machine == unit cost!
        let edge = compute_print_cost_breakdown(30.12, 4809.6, 33.33, 1.50, 1);
        assert_eq!(
            edge.material_cost_cents + edge.machine_cost_cents,
            edge.estimated_unit_cost_cents
        );
        assert_eq!(edge.parts_per_bed, 1);
        assert_eq!(edge.bed_total_minutes, edge.print_time_minutes);

        // Multi-part bed with custom rates
        let batch = compute_print_cost_breakdown(40.0, 3600.0, 34.0, 2.50, 4);
        assert_eq!(batch.filament_cost_per_kg, 34.0);
        assert_eq!(batch.machine_rate_per_hr, 2.5);
        assert_eq!(format_usd_cents(batch.material_cost_cents), "1.36");
        assert_eq!(format_usd_cents(batch.machine_cost_cents), "2.50");
        assert_eq!(format_usd_cents(batch.estimated_unit_cost_cents), "3.86");
        assert_eq!(batch.parts_per_bed, 4);
        assert_eq!(batch.bed_total_minutes, 225.6);

        // Zero rates are respected cleanly
        let free = compute_print_cost_breakdown(50.0, 1800.0, 0.0, 0.0, 2);
        assert_eq!(format_usd_cents(free.material_cost_cents), "0.00");
        assert_eq!(format_usd_cents(free.machine_cost_cents), "0.00");
        assert_eq!(format_usd_cents(free.estimated_unit_cost_cents), "0.00");
    }
}

#[cfg(test)]
mod eco_governance_and_pdm_tests {
    use super::*;
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use bomcad_auth::SESSION_COOKIE_NAME;
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn req_json(
        app: &Router,
        method: Method,
        uri: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, cookie);
        let req_body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn setup_multi_user_eco_workspace() -> (Arc<V2State>, Router, String, String, String, String)
    {
        let state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480).expect("v2 state"),
        );
        let admin = state
            .auth
            .register_user("admin@ccb.example", "Alex Admin", "AdminPass!2026")
            .unwrap();
        let eng = state
            .auth
            .register_user("kelly@ccb.example", "Kelly Engineer", "EngPass!2026")
            .unwrap();
        let qa = state
            .auth
            .register_user("quinn@ccb.example", "Quinn QA", "QaPass!2026")
            .unwrap();
        let planner = state
            .auth
            .register_user("austin@ccb.example", "Austin Planner", "PlanPass!2026")
            .unwrap();

        let admin_sess = state
            .auth
            .authenticate_password("admin@ccb.example", "AdminPass!2026")
            .unwrap();
        let admin_cookie = format!("{SESSION_COOKIE_NAME}={}", admin_sess.raw_token);
        let app = v2_router(state.clone());

        let (st_t, t_json) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &admin_cookie,
            Some(json!({
                "slug": "ccb-org",
                "legal_name": "CCB Governance Corp",
                "company_code": "CCB1",
                "business_profile": "enterprise_mfg",
                "currency": "USD"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{t_json}");

        state
            .auth
            .grant_membership(&eng.user_id, "ccb-org", vec![Role::Engineer], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(
                &qa.user_id,
                "ccb-org",
                vec![Role::QualityInspector],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(
                &planner.user_id,
                "ccb-org",
                vec![Role::Planner],
                vec![],
                vec![],
            )
            .unwrap();

        let eng_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("kelly@ccb.example", "EngPass!2026")
                .unwrap()
                .raw_token
        );
        let qa_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("quinn@ccb.example", "QaPass!2026")
                .unwrap()
                .raw_token
        );
        let planner_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("austin@ccb.example", "PlanPass!2026")
                .unwrap()
                .raw_token
        );
        let _ = admin;
        (state, app, admin_cookie, eng_cookie, qa_cookie, planner_cookie)
    }

    #[tokio::test]
    async fn ccb_workflow_enforces_sod_stage_roles_sequential_order_artifacts_and_resubmit() {
        let (_state, app, admin_cookie, eng_cookie, qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;

        // 1. Draft ECO SoD: author (Admin) CANNOT self-approve even when workflow_id is omitted!
        let (st_c, c_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-GOV-01",
                "part_id": "VALVE-100",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Reinforce flange thickness"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{c_res}");

        let (st_self, self_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/approve",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_self, StatusCode::FORBIDDEN, "{self_res}");

        // 2. Submit to default WF-STANDARD-CCB (Eng + QA parallel -> Mfg sequential, plus cad_model & drawing_pdf artifacts).
        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1", "workflow_id": "WF-STANDARD-CCB" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");
        let checklist_ids: Vec<String> = sub_res["data"]["checklist"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["required"] == true)
            .map(|c| c["id"].as_str().unwrap().to_string())
            .collect();
        assert!(!checklist_ids.is_empty());

        // 3. Another Engineer CANNOT bypass CCB stages/checklists/artifacts via direct /approve!
        let (st_early, early_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/approve",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "single_owner_override": true })),
        )
        .await;
        assert_eq!(st_early, StatusCode::UNPROCESSABLE_ENTITY, "{early_res}");
        assert_eq!(early_res["error"]["code"], "WORKFLOW_SIGNOFFS_INCOMPLETE");
        assert!(
            !early_res["error"]["details"]["missing_required_artifacts"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        // 4. Stage role isolation: Role::Engineer gets 403 attempting to sign Quality Review stage!
        let (st_wrong_role, wrong_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-qa-review",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_wrong_role, StatusCode::FORBIDDEN, "{wrong_res}");

        // 5. Sequential stage order: Planner gets 422 WORKFLOW_STAGE_ORDER_VIOLATION signing Stage 2 before Stage 1!
        let (st_ooo, ooo_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/signoff",
            &planner_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-mfg-release",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_ooo, StatusCode::UNPROCESSABLE_ENTITY, "{ooo_res}");
        assert_eq!(ooo_res["error"]["code"], "WORKFLOW_STAGE_ORDER_VIOLATION");

        // 6. Engineer signs Engineering Review, QA signs Quality Review, then Request Changes -> Resubmit invalidates both!
        let (st_s1, s1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng-review",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_s1, StatusCode::OK, "{s1_res}");

        let (st_s2, s2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/signoff",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-qa-review",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_s2, StatusCode::OK, "{s2_res}");

        let (st_rc, rc_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/request-changes",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "note": "Update chamfer tolerance before release"
            })),
        )
        .await;
        assert_eq!(st_rc, StatusCode::OK, "{rc_res}");
        assert_eq!(rc_res["data"]["superseded_signoffs"], 2);

        let (st_resub, resub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_resub, StatusCode::OK, "{resub_res}");

        // After resubmit, Stage 2 is ONCE AGAIN blocked because Stage 1 signoffs were superseded!
        let (st_ooo2, ooo2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/signoff",
            &planner_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-mfg-release",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_ooo2, StatusCode::UNPROCESSABLE_ENTITY, "{ooo2_res}");
        assert_eq!(ooo2_res["error"]["code"], "WORKFLOW_STAGE_ORDER_VIOLATION");

        // 7. Attach required artifacts (CAD model + PDF drawing), complete checklist & fresh signoffs -> approves cleanly!
        let (st_f1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-100_RevB.step",
                "mime_type": "application/octet-stream",
                "content_base64": "U1RFUC1EQVRB",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-100",
                "eco_id": "ECO-GOV-01"
            })),
        )
        .await;
        assert_eq!(st_f1, StatusCode::CREATED);

        let (st_f2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-100_RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-100",
                "eco_id": "ECO-GOV-01"
            })),
        )
        .await;
        assert_eq!(st_f2, StatusCode::CREATED);

        for cid in &checklist_ids {
            let (st_chk, chk_res) = req_json(
                &app,
                Method::PATCH,
                &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/checklist/{cid}"),
                &eng_cookie,
                Some(json!({ "company": "CCB1", "completed": true })),
            )
            .await;
            assert_eq!(st_chk, StatusCode::OK, "{chk_res}");
        }

        for (stage, cookie) in [
            ("stage-eng-review", &eng_cookie),
            ("stage-qa-review", &qa_cookie),
            ("stage-mfg-release", &planner_cookie),
        ] {
            let (st_sg, sg_res) = req_json(
                &app,
                Method::POST,
                "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/signoff",
                cookie,
                Some(json!({
                    "company": "CCB1",
                    "stage_id": stage,
                    "decision": "approved"
                })),
            )
            .await;
            assert_eq!(st_sg, StatusCode::OK, "stage {stage} failed: {sg_res}");
        }

        // Verify ECO detail includes full EventStore audit_events and approved status!
        let (st_det, det_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GOV-01/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det, StatusCode::OK, "{det_res}");
        assert_eq!(det_res["data"]["eco"]["status"], "approved");
        assert!(
            det_res["data"]["audit_events"]
                .as_array()
                .unwrap()
                .len()
                >= 4
        );
    }

    #[tokio::test]
    async fn pdm_immutability_revise_transitions_and_qa_mtr_upload() {
        let (_state, app, _admin_cookie, eng_cookie, qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        // Upload an in_work drawing file (Rev A).
        let (st_up, up_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING_RevA.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-1"
            })),
        )
        .await;
        assert_eq!(st_up, StatusCode::CREATED, "{up_res}");
        let file_id = up_res["data"]["file_id"].as_str().unwrap().to_string();

        // Direct in_work -> released MUST fail with 422!
        let (st_direct, direct_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released" })),
        )
        .await;
        assert_eq!(st_direct, StatusCode::UNPROCESSABLE_ENTITY, "{direct_res}");

        // Check out -> transition to under_review (alias) -> attempting release while checked out MUST fail!
        let (st_co, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/checkout"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_co, StatusCode::OK);

        let (st_rev, rev_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "under_review" })),
        )
        .await;
        assert_eq!(st_rev, StatusCode::OK, "{rev_res}");
        assert_eq!(rev_res["data"]["pdm_state"], "pending_approval");

        let (st_rel_co, rel_co_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released" })),
        )
        .await;
        assert_eq!(st_rel_co, StatusCode::UNPROCESSABLE_ENTITY, "{rel_co_res}");

        // Check in -> release succeeds!
        let (st_ci, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/checkin"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_ci, StatusCode::OK);

        let (st_rel, rel_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released" })),
        )
        .await;
        assert_eq!(st_rel, StatusCode::OK, "{rel_res}");

        // Released file is immutable: checkout AND in-place checkin MUST return 422 PDM_RELEASED_IMMUTABLE!
        let (st_co2, co2_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/checkout"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_co2, StatusCode::UNPROCESSABLE_ENTITY, "{co2_res}");
        assert_eq!(co2_res["error"]["code"], "PDM_RELEASED_IMMUTABLE");

        let (st_ci2, ci2_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/checkin"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_ci2, StatusCode::UNPROCESSABLE_ENTITY, "{ci2_res}");
        assert_eq!(ci2_res["error"]["code"], "PDM_RELEASED_IMMUTABLE");

        // POST /files/{id}/revise clones released Rev A into new in_work Rev B with supersedes_file_id!
        let (st_rv, rv_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/revise"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_rv, StatusCode::CREATED, "{rv_res}");
        assert_eq!(rv_res["data"]["file"]["revision"], "B");
        assert_eq!(rv_res["data"]["file"]["pdm_state"], "in_work");
        assert_eq!(rv_res["data"]["file"]["supersedes_file_id"], file_id);

        // Transition original to obsolete -> obsolete -> released MUST fail with 422!
        let (st_obs, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "obsolete" })),
        )
        .await;
        assert_eq!(st_obs, StatusCode::OK);

        let (st_obs_rel, obs_rel_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released" })),
        )
        .await;
        assert_eq!(st_obs_rel, StatusCode::UNPROCESSABLE_ENTITY, "{obs_rel_res}");

        // Role::QualityInspector can upload certified supplier MTR PDF with pdm_state="released"!
        let (st_mtr, mtr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HEAT-9921-MTR.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "doc_kind": "mtr",
                "linked_entity_kind": "work_order",
                "linked_entity_id": "WO-1001",
                "pdm_state": "released"
            })),
        )
        .await;
        assert_eq!(st_mtr, StatusCode::CREATED, "{mtr_res}");
        assert_eq!(mtr_res["data"]["pdm_state"], "released");
    }

    #[test]
    fn datuv_change_qty_closes_old_line_and_appends_new_dated_line() {
        let mut lines = vec![BomLineRecord {
            component_item_id: PartId::new("BOLT-M8"),
            qty_per: Decimal::from(4),
            unit: Unit::Ea,
            component_scrap_pct: Decimal::ZERO,
            is_phantom: false,
            operation_seq: None,
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }];
        let eff = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        let changes = vec![EcoBomChangeRecord {
            action: "change_qty".to_string(),
            part_id: PartId::new("BOLT-M8"),
            replacement_part_id: None,
            qty_per: Some(Decimal::from(6)),
            unit: Some(Unit::Ea),
            note: None,
        }];
        apply_eco_bom_changes_to_lines(&mut lines, &changes, eff, true);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].qty_per, Decimal::from(4));
        assert_eq!(
            lines[0].effective_to,
            Some(NaiveDate::from_ymd_opt(2026, 6, 30).unwrap())
        );
        assert_eq!(lines[1].qty_per, Decimal::from(6));
        assert_eq!(lines[1].effective_from, Some(eff));
        assert_eq!(lines[1].effective_to, None);
    }

    #[tokio::test]
    async fn workflow_sla_default_clearing_fit_gate_and_push_work_orders_guard() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;

        // 1. Workflow sla_hours persists and setting is_default clears prior default!
        let (st_wfs, _) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/workflows?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_wfs, StatusCode::OK);

        let (st_nw, nw_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Express 1-Stage CCB",
                "lane": "standard_ccb",
                "sla_hours": 36,
                "is_default": true,
                "block_self_approval": true,
                "stages": [
                    {
                        "stage_id": "stage-peer",
                        "name": "Peer Eng Signoff",
                        "order": 1,
                        "mode": "sequential",
                        "roles": ["engineer", "admin"],
                        "min_approvals": 1,
                        "sla_hours": 36
                    }
                ],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_nw, StatusCode::CREATED, "{nw_res}");
        assert_eq!(nw_res["data"]["workflow"]["sla_hours"], 36);
        let new_wf_id = nw_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_list_wf, list_wf_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/workflows?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_list_wf, StatusCode::OK);
        let defaults: Vec<&Value> = list_wf_res["data"]["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["is_default"] == true)
            .collect();
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0]["workflow_id"], new_wf_id);

        // 2. Push to WOs blocks Draft ECO with 422!
        let (st_ec, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-FIT-01",
                "part_id": "PUMP-ASSY",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Swap gasket on pump assembly",
                "workflow_id": new_wf_id,
                "bom_changes": [
                    { "action": "replace_part", "part_id": "GASKET-OLD", "replacement_part_id": "GASKET-NEW", "qty_per": "2" }
                ]
            })),
        )
        .await;
        assert_eq!(st_ec, StatusCode::CREATED);

        let (st_push_draft, push_draft_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-01/push-work-orders",
            &planner_cookie,
            Some(json!({ "company": "CCB1", "work_order_ids": ["WO-PUMP-1"] })),
        )
        .await;
        assert_eq!(st_push_draft, StatusCode::UNPROCESSABLE_ENTITY, "{push_draft_res}");

        // 3. Failing fit rule with gate_eco=true blocks ECO approve with 422 FIT_RULE_FAILED!
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        db.upsert_cad_fit_rule(&CadFitRuleRow {
            rule_id: "FITRULE-PUMP-01".to_string(),
            company: co.clone(),
            part_id: "PUMP-ASSY".to_string(),
            name: "Impeller to Housing Clearance".to_string(),
            solid_a: "impeller".to_string(),
            solid_b: "housing".to_string(),
            min_clearance_mm: 0.5,
            max_clearance_mm: None,
            gate_eco: true,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-FAIL-01".to_string(),
            company: co.clone(),
            file_id: "inline".to_string(),
            part_id: "PUMP-ASSY".to_string(),
            verdict: "fail".to_string(),
            results_json: json!({
                "kind": "fit_rules_run",
                "results": [{ "rule_id": "FITRULE-PUMP-01", "passed": false, "state": "clashes" }]
            })
            .to_string(),
            created_at: Utc::now().to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_sub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK);

        // Sign off peer stage: auto-approve is held back while fit rule is failing!
        let (st_sg, sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-01/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-peer",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_sg, StatusCode::OK, "{sg_res}");
        assert_eq!(sg_res["data"]["auto_approved"], false);

        let (st_app_fail, app_fail_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-01/approve",
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_app_fail, StatusCode::UNPROCESSABLE_ENTITY, "{app_fail_res}");
        assert_eq!(app_fail_res["error"]["code"], "FIT_RULE_FAILED");

        // Record a passing fit run -> ECO approves cleanly!
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-PASS-02".to_string(),
            company: co.clone(),
            file_id: "inline".to_string(),
            part_id: "PUMP-ASSY".to_string(),
            verdict: "pass".to_string(),
            results_json: json!({
                "kind": "fit_rules_run",
                "results": [{ "rule_id": "FITRULE-PUMP-01", "passed": true, "state": "fits" }]
            })
            .to_string(),
            created_at: (Utc::now() + Duration::seconds(2)).to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_app_ok, app_ok_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-01/approve",
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_app_ok, StatusCode::OK, "{app_ok_res}");
        assert_eq!(app_ok_res["data"]["eco"]["status"], "approved");

        // 4. Push approved ECO to open WO with empty components -> hydrates from BOM, applies redlines, emits wo.components_updated!
        let today = Utc::now().date_naive();
        let plant_id = resolve_default_plant(&db, &co, None).unwrap();
        db.with_writer_tx(|tx| {
            let bom = BomRecord {
                id: "BOM-PUMP-A".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                parent_item_id: PartId::new("PUMP-ASSY"),
                revision: Revision::new("A"),
                alt_bom: "01".to_string(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![BomLineRecord {
                    component_item_id: PartId::new("GASKET-OLD"),
                    qty_per: Decimal::from(1),
                    unit: Unit::Ea,
                    component_scrap_pct: Decimal::ZERO,
                    is_phantom: false,
                    operation_seq: None,
                    is_optional: false,
                    effective_from: None,
                    effective_to: None,
                    alt_group: None,
                    usage_probability_pct: None,
                    is_co_product: false,
                    is_by_product: false,
                }],
            };
            let _ = MasterStore::create(tx, &bom)?;
            let wo = WorkOrderRecord {
                id: "WO-PUMP-1".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                item_id: PartId::new("PUMP-ASSY"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(5),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: Some("BOM-PUMP-A".to_string()),
                routing_id: None,
                start_date: today,
                due_date: today + Duration::days(7),
                status: MasterWorkOrderStatus::Released,
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".to_string(),
                is_rush: false,
                components: Vec::new(),
            };
            let _ = MasterStore::create(tx, &wo)?;
            Ok(())
        })
        .unwrap();

        let (st_push, push_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-01/push-work-orders",
            &planner_cookie,
            Some(json!({ "company": "CCB1", "work_order_ids": ["WO-PUMP-1"] })),
        )
        .await;
        assert_eq!(st_push, StatusCode::OK, "{push_res}");
        assert_eq!(push_res["data"]["updated_count"], 1);

        let updated_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-PUMP-1"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(updated_wo.revision.as_str(), "B");
        assert_eq!(updated_wo.components.len(), 1);
        assert_eq!(updated_wo.components[0].part_id.as_str(), "GASKET-NEW");
        assert_eq!(updated_wo.components[0].qty_required, Decimal::from(10));

        let wo_events = db
            .query(&EventFilter {
                company: Some(co),
                aggregate_type: Some("wo".to_string()),
                aggregate_id: Some("WO-PUMP-1".to_string()),
                event_type: Some("wo.components_updated".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(wo_events.len(), 1);
        assert_eq!(wo_events[0].plant.as_ref(), Some(&plant_id));
        assert_eq!(wo_events[0].payload["components_replaced"], true);
        assert_eq!(wo_events[0].payload["components"][0]["part_id"], "GASKET-NEW");
        assert_eq!(wo_events[0].payload["components"][0]["qty_required"], "10");
    }

    #[tokio::test]
    async fn patch_eco_locks_substantive_fields_outside_draft_and_signoff_rejects_rejected_eco() {
        let (_state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let (st_c, c_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-LOCK-01",
                "part_id": "BRACKET-10",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Initial draft title"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{c_res}");

        // Draft ECO allows substantive edits.
        let (st_p1, p1_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "title": "Updated draft title" })),
        )
        .await;
        assert_eq!(st_p1, StatusCode::OK, "{p1_res}");
        assert_eq!(p1_res["data"]["eco"]["title"], "Updated draft title");

        // Submit -> status becomes in_review.
        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1", "workflow_id": "WF-STANDARD-CCB" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");

        // Substantive edits MUST return 409 CONFLICT while in_review.
        let (st_blk_title, blk_title_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "title": "Sneaky edit during review" })),
        )
        .await;
        assert_eq!(st_blk_title, StatusCode::CONFLICT, "{blk_title_res}");

        let (st_blk_bom, blk_bom_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "bom_changes": [
                    { "action": "add_part", "part_id": "SCREW-M4", "qty_per": "4" }
                ]
            })),
        )
        .await;
        assert_eq!(st_blk_bom, StatusCode::CONFLICT, "{blk_bom_res}");

        // Non-substantive linkage updates (wbs_id, external_issue_key, assignee, priority, due_date) succeed.
        let (st_link, link_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "wbs_id": "WBS-2026-01",
                "external_issue_key": "ENG-404",
                "assignee": "kelly",
                "priority": "high",
                "due_date": "2026-08-15"
            })),
        )
        .await;
        assert_eq!(st_link, StatusCode::OK, "{link_res}");
        assert_eq!(link_res["data"]["eco"]["wbs_id"], "WBS-2026-01");
        assert_eq!(link_res["data"]["eco"]["external_issue_key"], "ENG-404");

        // Request changes -> substantive edit is permitted again.
        let (st_rc, rc_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01/request-changes",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "note": "Revise title and redlines" })),
        )
        .await;
        assert_eq!(st_rc, StatusCode::OK, "{rc_res}");

        let (st_edit_cr, edit_cr_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "title": "Revised after change request" })),
        )
        .await;
        assert_eq!(st_edit_cr, StatusCode::OK, "{edit_cr_res}");

        // Reject ECO -> substantive PATCH returns 409 AND signoff MUST be rejected with 409!
        let (st_rej, rej_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01/reject",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "reason": "Superseded by redesign" })),
        )
        .await;
        assert_eq!(st_rej, StatusCode::OK, "{rej_res}");

        let (st_rej_patch, rej_patch_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "title": "Cannot edit rejected" })),
        )
        .await;
        assert_eq!(st_rej_patch, StatusCode::CONFLICT, "{rej_patch_res}");

        let (st_rej_sg, rej_sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LOCK-01/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng-review",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_rej_sg, StatusCode::CONFLICT, "{rej_sg_res}");
    }

    #[tokio::test]
    async fn pdm_hardens_mtr_exemption_terminal_obsolete_and_obsolete_rbac() {
        let (_state, app, _admin_cookie, eng_cookie, qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;

        // 1. QA cannot smuggle doc_kind="mtr" on a .mesh file (even with work_order or spoofed pdf mime).
        let (st_mesh_mtr, mesh_mtr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE.mesh",
                "mime_type": "application/octet-stream",
                "content_base64": "TUVTSA==",
                "doc_kind": "mtr",
                "linked_entity_kind": "work_order",
                "linked_entity_id": "WO-900",
                "pdm_state": "released"
            })),
        )
        .await;
        assert_eq!(st_mesh_mtr, StatusCode::FORBIDDEN, "{mesh_mtr_res}");

        let (st_spoof, spoof_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE.mesh",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "doc_kind": "mtr",
                "linked_entity_kind": "work_order",
                "linked_entity_id": "WO-900",
                "pdm_state": "released"
            })),
        )
        .await;
        assert_eq!(st_spoof, StatusCode::FORBIDDEN, "{spoof_res}");

        // 2. QA cannot smuggle doc_kind="mtr" on an item-linked PDF or unlinked PDF.
        let (st_item_mtr, item_mtr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "DRAWING-100.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "doc_kind": "mtr",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-100",
                "pdm_state": "released"
            })),
        )
        .await;
        assert_eq!(st_item_mtr, StatusCode::FORBIDDEN, "{item_mtr_res}");

        // 3. Valid lot-linked PDF MTR uploaded as released by QA succeeds.
        let (st_lot_mtr, lot_mtr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HEAT-LOT-42.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "doc_kind": "mtr",
                "linked_entity_kind": "lot",
                "linked_entity_id": "LOT-42",
                "pdm_state": "released"
            })),
        )
        .await;
        assert_eq!(st_lot_mtr, StatusCode::CREATED, "{lot_mtr_res}");
        assert_eq!(lot_mtr_res["data"]["pdm_state"], "released");

        // 4. Upload in_work .mesh linked to item -> doc_kind="mtr" cannot bypass review gate or ApproveEco on transition!
        let (st_up, up_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING.mesh",
                "mime_type": "application/octet-stream",
                "content_base64": "TUVTSA==",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-1"
            })),
        )
        .await;
        assert_eq!(st_up, StatusCode::CREATED, "{up_res}");
        let file_id = up_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_qa_tr, qa_tr_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &qa_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released", "doc_kind": "mtr" })),
        )
        .await;
        assert_eq!(st_qa_tr, StatusCode::FORBIDDEN, "{qa_tr_res}");

        let (st_eng_bypass, eng_bypass_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released", "doc_kind": "mtr" })),
        )
        .await;
        assert_eq!(
            st_eng_bypass,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{eng_bypass_res}"
        );

        // 5. Release properly -> released -> obsolete requires Permission::ApproveEco!
        let (st_pend, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "pending_approval" })),
        )
        .await;
        assert_eq!(st_pend, StatusCode::OK);

        let (st_rel, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released" })),
        )
        .await;
        assert_eq!(st_rel, StatusCode::OK);

        let (st_plan_obs, plan_obs_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &planner_cookie,
            Some(json!({ "company": "CCB1", "to_state": "obsolete" })),
        )
        .await;
        assert_eq!(st_plan_obs, StatusCode::FORBIDDEN, "{plan_obs_res}");

        let (st_eng_obs, eng_obs_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "obsolete" })),
        )
        .await;
        assert_eq!(st_eng_obs, StatusCode::OK, "{eng_obs_res}");

        // 6. Obsolete is terminal: ANY transition out of obsolete returns 422 PDM_OBSOLETE_TERMINAL.
        for next_state in ["in_work", "pending_approval", "released", "obsolete"] {
            let (st_term, term_res) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/ccb-org/files/{file_id}/transition"),
                &eng_cookie,
                Some(json!({ "company": "CCB1", "to_state": next_state })),
            )
            .await;
            assert_eq!(
                st_term,
                StatusCode::UNPROCESSABLE_ENTITY,
                "transition obsolete -> {next_state} failed: {term_res}"
            );
            assert_eq!(term_res["error"]["code"], "PDM_OBSOLETE_TERMINAL");
        }
    }

    #[tokio::test]
    async fn checklist_patch_protects_required_and_label_fields() {
        let (_state, app, admin_cookie, eng_cookie, _qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let (st_c, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CHK-01",
                "part_id": "SHAFT-50",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Tighten bearing journal tolerance"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED);

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHK-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1", "workflow_id": "WF-STANDARD-CCB" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");
        let req_item_id = sub_res["data"]["checklist"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["required"] == true)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Non-ApproveEco user (Planner) gets 403 mutating required or label.
        let (st_plan_req, plan_req_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHK-01/checklist/{req_item_id}"),
            &planner_cookie,
            Some(json!({ "company": "CCB1", "completed": false, "required": false })),
        )
        .await;
        assert_eq!(st_plan_req, StatusCode::FORBIDDEN, "{plan_req_res}");

        let (st_plan_lbl, plan_lbl_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHK-01/checklist/{req_item_id}"),
            &planner_cookie,
            Some(json!({ "company": "CCB1", "completed": false, "label": "Tampered" })),
        )
        .await;
        assert_eq!(st_plan_lbl, StatusCode::FORBIDDEN, "{plan_lbl_res}");

        // Engineer (ApproveEco) STILL gets 409 trying to downgrade required: true -> false while in_review!
        let (st_downgrade, downgrade_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHK-01/checklist/{req_item_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": false, "required": false })),
        )
        .await;
        assert_eq!(st_downgrade, StatusCode::CONFLICT, "{downgrade_res}");

        // Normal completion toggle without mutating required/label still succeeds for Planner.
        let (st_ok, ok_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHK-01/checklist/{req_item_id}"),
            &planner_cookie,
            Some(json!({ "company": "CCB1", "completed": true })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{ok_res}");
        assert_eq!(ok_res["data"]["item"]["required"], true);
        assert_eq!(ok_res["data"]["item"]["completed"], true);
    }

    #[tokio::test]
    async fn fit_gate_binds_to_eco_after_file_id_ignoring_stale_rev_a_pass() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Peer Fit Gate WF",
                "lane": "standard_ccb",
                "block_self_approval": true,
                "stages": [{
                    "stage_id": "stage-peer",
                    "name": "Peer Review",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        db.upsert_cad_fit_rule(&CadFitRuleRow {
            rule_id: "FITRULE-BRK-01".to_string(),
            company: co.clone(),
            part_id: "BRACKET-200".to_string(),
            name: "Bracket Mounting Boss Clearance".to_string(),
            solid_a: "bracket".to_string(),
            solid_b: "boss".to_string(),
            min_clearance_mm: 0.4,
            max_clearance_mm: None,
            gate_eco: true,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

        // Stale passing fit run on Rev A file MUST NOT satisfy Rev B after_file_id!
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-REVA-PASS".to_string(),
            company: co.clone(),
            file_id: "FILE-REV-A".to_string(),
            part_id: "BRACKET-200".to_string(),
            verdict: "pass".to_string(),
            results_json: json!({
                "kind": "fit_rules_run",
                "results": [{ "rule_id": "FITRULE-BRK-01", "passed": true, "state": "fits" }]
            })
            .to_string(),
            created_at: Utc::now().to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_c, c_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-FIT-REVB",
                "part_id": "BRACKET-200",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Thickened Rev B bracket",
                "workflow_id": wf_id,
                "before_file_id": "FILE-REV-A",
                "after_file_id": "FILE-REV-B"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{c_res}");

        let (st_sub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-REVB/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK);

        let (st_sg, sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-REVB/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-peer",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_sg, StatusCode::OK, "{sg_res}");
        assert_eq!(sg_res["data"]["auto_approved"], false);

        let (st_blk, blk_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-REVB/approve",
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_blk, StatusCode::UNPROCESSABLE_ENTITY, "{blk_res}");
        assert_eq!(blk_res["error"]["code"], "FIT_RULE_FAILED");

        // Now record a passing fit run bound to FILE-REV-B -> approval succeeds!
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-REVB-PASS".to_string(),
            company: co,
            file_id: "FILE-REV-B".to_string(),
            part_id: "BRACKET-200".to_string(),
            verdict: "pass".to_string(),
            results_json: json!({
                "kind": "fit_rules_run",
                "results": [{ "rule_id": "FITRULE-BRK-01", "passed": true, "state": "fits" }]
            })
            .to_string(),
            created_at: (Utc::now() + Duration::seconds(2)).to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_app, app_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-FIT-REVB/approve",
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_app, StatusCode::OK, "{app_res}");
        assert_eq!(app_res["data"]["eco"]["status"], "approved");
    }

    #[test]
    fn eco_to_wo_wip_integrity_preserves_issued_lines_and_blocks_silent_delete() {
        let mut components = vec![
            WorkOrderComponentRecord {
                part_id: PartId::new("SEAL-OLD"),
                description: "NBR O-Ring Seal".to_string(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::from(4),
                unit: Unit::Ea,
            },
            WorkOrderComponentRecord {
                part_id: PartId::new("WASHER-ISSUED"),
                description: "Copper Crush Washer".to_string(),
                qty_required: Decimal::from(5),
                qty_issued: Decimal::from(2),
                unit: Unit::Ea,
            },
            WorkOrderComponentRecord {
                part_id: PartId::new("LABEL-UNISSUED"),
                description: "Rev A Serial Tag".to_string(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            },
        ];
        let changes = vec![
            EcoBomChangeRecord {
                action: "replace_part".to_string(),
                part_id: PartId::new("SEAL-OLD"),
                replacement_part_id: Some(PartId::new("SEAL-FKM-NEW")),
                qty_per: Some(Decimal::from(1)),
                unit: Some(Unit::Ea),
                note: None,
            },
            EcoBomChangeRecord {
                action: "remove".to_string(),
                part_id: PartId::new("WASHER-ISSUED"),
                replacement_part_id: None,
                qty_per: None,
                unit: None,
                note: None,
            },
            EcoBomChangeRecord {
                action: "remove".to_string(),
                part_id: PartId::new("LABEL-UNISSUED"),
                replacement_part_id: None,
                qty_per: None,
                unit: None,
                note: None,
            },
        ];
        let mut names = BTreeMap::new();
        names.insert("SEAL-FKM-NEW".to_string(), "FKM Viton O-Ring".to_string());

        let warnings = apply_eco_bom_redlines_to_wo_components(
            "WO-WIP-1",
            &mut components,
            &changes,
            Decimal::from(10),
            &names,
        );

        assert_eq!(warnings.len(), 2, "expected 2 cutover warnings: {warnings:?}");
        // Unissued removed line WAS deleted; issued removed line & issued replaced line were preserved + new line appended!
        assert_eq!(components.len(), 3, "{components:?}");

        let old_seal = components
            .iter()
            .find(|c| c.part_id.as_str() == "SEAL-OLD")
            .expect("issued SEAL-OLD line must NEVER be mutated or deleted");
        assert_eq!(old_seal.qty_issued, Decimal::from(4));
        assert_eq!(old_seal.qty_required, Decimal::from(4));
        assert!(old_seal.description.contains("MIGO 262"));
        assert!(old_seal.description.contains("SEAL-FKM-NEW"));

        let new_seal = components
            .iter()
            .find(|c| c.part_id.as_str() == "SEAL-FKM-NEW")
            .expect("replacement SEAL-FKM-NEW line must be appended");
        assert_eq!(new_seal.qty_issued, Decimal::ZERO);
        assert_eq!(new_seal.qty_required, Decimal::from(6));

        let issued_washer = components
            .iter()
            .find(|c| c.part_id.as_str() == "WASHER-ISSUED")
            .expect("issued WASHER-ISSUED line must NOT be silently deleted");
        assert_eq!(issued_washer.qty_issued, Decimal::from(2));
        assert_eq!(issued_washer.qty_required, Decimal::from(2));
        assert!(issued_washer.description.contains("MIGO 262"));
    }

    #[tokio::test]
    async fn ccb_qa_can_bounce_eco_and_implement_preserves_immutable_revs_pdm_and_pos() {
        use bomcad_erp_core::VendorId;
        use bomcad_master::PoLineRecord;

        let (state, app, admin_cookie, eng_cookie, qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        let plant = resolve_default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();

        // Seed Rev A Item, BOM, Routing, Replacement Bought Item, and Open PO for old part.
        db.with_writer_tx(|tx| {
            let parent_item = ItemRecord {
                id: PartId::new("ACTUATOR-500"),
                company: co.clone(),
                sku: "ACTUATOR-500".to_string(),
                name: "Linear Actuator Assembly".to_string(),
                description: "Actuator".to_string(),
                kind: ItemKind::Manufactured,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(120),
                default_sell_price: Decimal::from(250),
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            };
            let _ = MasterStore::create(tx, &parent_item)?;
            let new_bought = ItemRecord {
                id: PartId::new("BEARING-NEW"),
                company: co.clone(),
                sku: "BEARING-NEW".to_string(),
                name: "Ceramic Angular Bearing".to_string(),
                description: "Bought bearing".to_string(),
                kind: ItemKind::Purchased,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(18),
                default_sell_price: Decimal::ZERO,
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: Some("PG-MECH".to_string()),
                procurement_type: Some("F".to_string()),
            };
            let _ = MasterStore::create(tx, &new_bought)?;
            let bom_a = BomRecord {
                id: "BOM-ACT500-A".to_string(),
                company: co.clone(),
                plant_id: plant.clone(),
                parent_item_id: PartId::new("ACTUATOR-500"),
                revision: Revision::new("A"),
                alt_bom: "01".to_string(),
                valid_from: Some(today - Duration::days(30)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![BomLineRecord {
                    component_item_id: PartId::new("BEARING-OLD"),
                    qty_per: Decimal::from(2),
                    unit: Unit::Ea,
                    component_scrap_pct: Decimal::ZERO,
                    is_phantom: false,
                    operation_seq: None,
                    is_optional: false,
                    effective_from: None,
                    effective_to: None,
                    alt_group: None,
                    usage_probability_pct: None,
                    is_co_product: false,
                    is_by_product: false,
                }],
            };
            let _ = MasterStore::create(tx, &bom_a)?;
            let rt_a = RoutingRecord {
                id: "RT-ACT500-A".to_string(),
                company: co.clone(),
                plant_id: plant.clone(),
                item_id: PartId::new("ACTUATOR-500"),
                revision: Revision::new("A"),
                ops: vec![RoutingOpRecord {
                    op_seq: 10,
                    name: "Press Bearings".to_string(),
                    work_center_id: "WC-ASM".to_string(),
                    setup_minutes: Decimal::from(15),
                    run_minutes_per_unit: Decimal::from(8),
                    is_outside_process: false,
                    subcontract_vendor_id: None,
                    outside_min_lot_charge: None,
                    outside_per_unit_charge: None,
                    inspection_plan_id: None,
                }],
            };
            let _ = MasterStore::create(tx, &rt_a)?;
            let po = PurchaseOrderRecord {
                id: "PO-OBS-1".to_string(),
                company: co.clone(),
                plant_id: plant.clone(),
                vendor_id: VendorId::new("VEND-BRG"),
                order_date: today,
                expected_date: Some(today + Duration::days(10)),
                currency: Currency::USD,
                is_subcontract: false,
                parent_wo_id: None,
                status: MasterPoStatus::Issued,
                lines: vec![PoLineRecord {
                    line_no: 1,
                    item_id: PartId::new("BEARING-OLD"),
                    description: "Legacy Steel Bearing".to_string(),
                    unit_cost: Decimal::from(12),
                    unit: Unit::Ea,
                    qty_ordered: Decimal::from(20),
                    qty_received: Decimal::ZERO,
                    require_mtr_cert: false,
                    item_category: "stock".to_string(),
                    expense_account: None,
                    cost_center: None,
                    vendor_promise_date: None,
                    work_order_id: None,
                    wbs_id: None,
                    required_date: None,
                    vendor_confirmed_date: None,
                }],
                landed_cost_charges: Vec::new(),
                required_date: None,
                vendor_confirmed_date: None,
                vendor_ack_status: None,
                carrier: None,
                tracking_number: None,
                expedite_notes: Vec::new(),
            };
            let _ = MasterStore::create(tx, &po)?;
            Ok(())
        })
        .unwrap();

        // Upload before (Rev A, released via transition) and after (Rev B, in_work) CAD files.
        let (st_f_a, f_a_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "ACTUATOR-500_RevA.step",
                "content_base64": "UkVWQQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "ACTUATOR-500"
            })),
        )
        .await;
        assert_eq!(st_f_a, StatusCode::CREATED, "{f_a_res}");
        let file_a = f_a_res["data"]["file_id"].as_str().unwrap().to_string();
        let _ = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_a}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "pending_approval" })),
        )
        .await;
        let _ = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_a}/transition"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "to_state": "released" })),
        )
        .await;

        let (st_f_b, f_b_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "ACTUATOR-500_RevB.step",
                "content_base64": "UkVWQg==",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "ACTUATOR-500",
                "supersedes_file_id": file_a
            })),
        )
        .await;
        assert_eq!(st_f_b, StatusCode::CREATED, "{f_b_res}");
        let file_b = f_b_res["data"]["file_id"].as_str().unwrap().to_string();

        // Create 1-stage workflow and ECO.
        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Fast Bearing ECO WF",
                "lane": "standard_ccb",
                "block_self_approval": true,
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1,
                    "sla_hours": 12,
                    "escalation_role": "admin"
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"].as_str().unwrap().to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-IMMUT-01",
                "part_id": "ACTUATOR-500",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Upgrade actuator bearing to ceramic",
                "workflow_id": wf_id,
                "before_file_id": file_a,
                "after_file_id": file_b,
                "bom_changes": [{
                    "action": "replace_part",
                    "part_id": "BEARING-OLD",
                    "replacement_part_id": "BEARING-NEW",
                    "qty_per": "2"
                }],
                "routing_changes": [{
                    "action": "update",
                    "seq": 10,
                    "op_name": "Press Ceramic Bearings",
                    "run_min_per_unit": "10"
                }]
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_sub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-IMMUT-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK);

        // QualityInspector CAN now request changes on an ECO (fixes 403 CCB reviewer trap!).
        let (st_qa_rc, qa_rc_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-IMMUT-01/request-changes",
            &qa_cookie,
            Some(json!({ "company": "CCB1", "note": "Verify bearing preload spec" })),
        )
        .await;
        assert_eq!(st_qa_rc, StatusCode::OK, "{qa_rc_res}");
        assert_eq!(qa_rc_res["data"]["eco"]["status"], "changes_requested");

        // Resubmit, signoff by Engineer, implement!
        let (st_resub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-IMMUT-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_resub, StatusCode::OK);

        let (st_sg, sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-IMMUT-01/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_sg, StatusCode::OK, "{sg_res}");
        assert_eq!(sg_res["data"]["eco"]["status"], "approved");

        let (st_imp, imp_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-IMMUT-01/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_imp, StatusCode::OK, "{imp_res}");

        // 1. Rev A BOM & Routing preserved untouched; NEW immutable Rev B records inserted!
        let bom_a_after = db
            .with_reader(|c| MasterStore::get::<BomRecord>(c, "BOM-ACT500-A"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(bom_a_after.revision.as_str(), "A");
        assert_eq!(bom_a_after.lines[0].component_item_id.as_str(), "BEARING-OLD");

        let created_boms = imp_res["data"]["created_bom_ids"].as_array().unwrap();
        assert_eq!(created_boms.len(), 1);
        let bom_b = db
            .with_reader(|c| MasterStore::get::<BomRecord>(c, created_boms[0].as_str().unwrap()))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(bom_b.revision.as_str(), "B");
        assert_eq!(bom_b.lines[0].component_item_id.as_str(), "BEARING-NEW");

        let rt_a_after = db
            .with_reader(|c| MasterStore::get::<RoutingRecord>(c, "RT-ACT500-A"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(rt_a_after.revision.as_str(), "A");
        assert_eq!(rt_a_after.ops[0].name, "Press Bearings");

        let created_rts = imp_res["data"]["created_routing_ids"].as_array().unwrap();
        assert_eq!(created_rts.len(), 1);
        let rt_b = db
            .with_reader(|c| MasterStore::get::<RoutingRecord>(c, created_rts[0].as_str().unwrap()))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(rt_b.revision.as_str(), "B");
        assert_eq!(rt_b.ops[0].name, "Press Ceramic Bearings");

        // 2. Automatic PDM release of after_file_id and obsolescence of before_file_id!
        let row_a = load_tenant_file_row(&db, &co, &file_a).unwrap();
        let row_b = load_tenant_file_row(&db, &co, &file_b).unwrap();
        assert_eq!(row_a.pdm_state, "obsolete");
        assert_eq!(row_b.pdm_state, "released");
        assert_eq!(row_b.revision.as_deref(), Some("B"));

        // 3. Obsolete PO alert & auto-staged replacement PR created!
        let po_alerts = imp_res["data"]["obsolete_po_alerts"].as_array().unwrap();
        assert_eq!(po_alerts.len(), 1);
        assert_eq!(po_alerts[0]["po_id"], "PO-OBS-1");
        assert_eq!(po_alerts[0]["action"], "cancel_or_change_po");

        let staged_prs = imp_res["data"]["staged_prs"].as_array().unwrap();
        assert_eq!(staged_prs.len(), 1);
        assert_eq!(staged_prs[0]["part_id"], "BEARING-NEW");
        assert_eq!(staged_prs[0]["qty"], "20");
    }

    #[tokio::test]
    async fn workflow_audit_versioning_delete_guard_and_pdm_discipline() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        // 1. Create workflow v1 -> creates signed eco_workflow.created event.
        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Versioned CCB WF",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-v1",
                    "name": "Eng V1",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1,
                    "sla_hours": 24,
                    "escalation_role": "admin"
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        assert_eq!(wf_res["data"]["workflow"]["version"], 1);
        let wf_id = wf_res["data"]["workflow"]["workflow_id"].as_str().unwrap().to_string();

        // Create ECO referencing workflow v1 -> captures immutable snapshot!
        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-SNAP-01",
                "part_id": "FRAME-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Reinforce weldment gusset",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");
        assert_eq!(eco_res["data"]["workflow_version"], 1);

        // Update workflow to v2 adding a second stage -> in-flight ECO STILL sees v1 snapshot!
        let (st_upd, upd_res) = req_json(
            &app,
            Method::PUT,
            &format!("/api/v2/tenants/ccb-org/ecm/workflows/{wf_id}"),
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Versioned CCB WF v2",
                "lane": "standard_ccb",
                "stages": [
                    {
                        "stage_id": "stage-v1",
                        "name": "Eng V1",
                        "order": 1,
                        "mode": "sequential",
                        "roles": ["engineer", "admin"],
                        "min_approvals": 1,
                        "sla_hours": 24
                    },
                    {
                        "stage_id": "stage-v2-extra",
                        "name": "Extra V2 Stage",
                        "order": 2,
                        "mode": "sequential",
                        "roles": ["admin"],
                        "min_approvals": 1,
                        "sla_hours": 48
                    }
                ],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_upd, StatusCode::OK, "{upd_res}");
        assert_eq!(upd_res["data"]["workflow"]["version"], 2);

        let (st_det, det_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SNAP-01/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det, StatusCode::OK, "{det_res}");
        assert_eq!(det_res["data"]["workflow"]["version"], 1);
        assert_eq!(det_res["data"]["workflow"]["stages"].as_array().unwrap().len(), 1);

        // Delete Protection: MUST block deleting workflow referenced by open ECO-SNAP-01 with 409!
        let (st_del_blk, del_blk_res) = req_json(
            &app,
            Method::DELETE,
            &format!("/api/v2/tenants/ccb-org/ecm/workflows/{wf_id}?company=CCB1"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_del_blk, StatusCode::CONFLICT, "{del_blk_res}");
        assert_eq!(del_blk_res["error"]["details"]["open_eco_ids"][0], "ECO-SNAP-01");

        let wf_events = db
            .query(&EventFilter {
                company: Some(co.clone()),
                aggregate_type: Some("eco_workflow".to_string()),
                aggregate_id: Some(wf_id.clone()),
                ..Default::default()
            })
            .unwrap();
        assert!(wf_events.iter().any(|e| e.event_type == "eco_workflow.created"));
        assert!(wf_events.iter().any(|e| e.event_type == "eco_workflow.updated"));

        // 2. PDM Discipline: direct upload into Released blocked with 400!
        let (st_rel_up, rel_up_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "DIRECT-RELEASE.step",
                "content_base64": "U1RFUA==",
                "pdm_state": "released"
            })),
        )
        .await;
        assert_eq!(st_rel_up, StatusCode::BAD_REQUEST, "{rel_up_res}");
        assert_eq!(rel_up_res["error"]["code"], "PDM_DIRECT_RELEASE_FORBIDDEN");

        // Upload child & parent files with explicit reference -> verify undo-checkout, admin force-unlock, and references!
        let (st_child, child_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "GUSSET.step",
                "content_base64": "R1VTU0VU",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "GUSSET-1"
            })),
        )
        .await;
        assert_eq!(st_child, StatusCode::CREATED, "{child_res}");
        let child_fid = child_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_parent, parent_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "FRAME-ASSY.step",
                "content_base64": "RlJBTUU=",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "FRAME-1",
                "child_file_ids": [child_fid]
            })),
        )
        .await;
        assert_eq!(st_parent, StatusCode::CREATED, "{parent_res}");
        let parent_fid = parent_res["data"]["file_id"].as_str().unwrap().to_string();

        // Check out -> Undo Check-Out releases lock without bumping revision!
        let (st_co, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{parent_fid}/checkout"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_co, StatusCode::OK);

        let (st_undo, undo_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/cad/files/{parent_fid}/undo-checkout"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_undo, StatusCode::OK, "{undo_res}");
        assert!(undo_res["data"]["file"]["checked_out_by"].is_null());
        assert_eq!(undo_res["data"]["file"]["revision"], "A");

        // Check out again -> Non-admin Force Unlock MUST return 403; Admin Force Unlock succeeds + logs pdm.force_unlocked!
        let (st_co2, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{parent_fid}/checkout"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_co2, StatusCode::OK);

        let (st_fu_eng, fu_eng_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/cad/files/{parent_fid}/force-unlock"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "reason": "Self force unlock attempt" })),
        )
        .await;
        assert_eq!(st_fu_eng, StatusCode::FORBIDDEN, "{fu_eng_res}");

        let (st_fu_adm, fu_adm_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/cad/files/{parent_fid}/force-unlock"),
            &admin_cookie,
            Some(json!({ "company": "CCB1", "reason": "Engineer on PTO during urgent release" })),
        )
        .await;
        assert_eq!(st_fu_adm, StatusCode::OK, "{fu_adm_res}");
        assert!(fu_adm_res["data"]["file"]["checked_out_by"].is_null());
        let fu_events = db
            .query(&EventFilter {
                company: Some(co),
                aggregate_type: Some("file".to_string()),
                aggregate_id: Some(parent_fid.clone()),
                event_type: Some("pdm.force_unlocked".to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(fu_events.len(), 1);
        assert_eq!(
            fu_events[0].payload["reason"],
            "Engineer on PTO during urgent release"
        );

        // Parent/Child CAD Contains & Where-Used references endpoint!
        let (st_ref_p, ref_p_res) = req_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ccb-org/cad/files/{parent_fid}/references?company=CCB1"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_ref_p, StatusCode::OK, "{ref_p_res}");
        assert_eq!(ref_p_res["data"]["contains"][0]["file_id"], child_fid);

        let (st_ref_c, ref_c_res) = req_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ccb-org/cad/files/{child_fid}/references?company=CCB1"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_ref_c, StatusCode::OK, "{ref_c_res}");
        assert_eq!(ref_c_res["data"]["where_used"][0]["file_id"], parent_fid);
    }

    async fn req_json_bearer(
        app: &Router,
        method: Method,
        uri: &str,
        bearer_token: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer_token}"));
        let req_body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn drawing_redlines_crud_rbac_and_rev_compare_end_to_end() {
        let (state, app, _admin_cookie, eng_cookie, qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let sales = state
            .auth
            .register_user("sam@ccb.example", "Sam Sales", "SalesPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("audrey@ccb.example", "Audrey Auditor", "AuditPass!2026")
            .unwrap();
        state
            .auth
            .grant_membership(&sales.user_id, "ccb-org", vec![Role::SalesRep], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&auditor.user_id, "ccb-org", vec![Role::Auditor], vec![], vec![])
            .unwrap();
        let sales_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("sam@ccb.example", "SalesPass!2026")
                .unwrap()
                .raw_token
        );
        let auditor_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("audrey@ccb.example", "AuditPass!2026")
                .unwrap()
                .raw_token
        );
        let agent_tok = state
            .auth
            .mint_agent_token(&sales.user_id, "ccb-org", "Drawing Agent", vec![], vec![], None)
            .unwrap();

        // Upload Rev A and Rev B drawing PDFs with distinct bytes (content_changed = true).
        let (st_a, res_a) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "BRACKET-100.pdf",
                "mime_type": "application/pdf",
                "content_base64": "UkVWX0FfRFJBV0lORw==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "BRACKET-100"
            })),
        )
        .await;
        assert_eq!(st_a, StatusCode::CREATED, "{res_a}");
        let rev_a_id = res_a["data"]["file_id"].as_str().unwrap().to_string();

        let (st_b, res_b) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "BRACKET-100.pdf",
                "mime_type": "application/pdf",
                "content_base64": "UkVWX0JfRFJBV0lOR19VUERBVEVE",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "BRACKET-100"
            })),
        )
        .await;
        assert_eq!(st_b, StatusCode::CREATED, "{res_b}");
        let rev_b_id = res_b["data"]["file_id"].as_str().unwrap().to_string();

        // RBAC before JSON body parse: SalesRep, Auditor, and Agent sending incomplete `{}` MUST get 403 (never 422)!
        for (label, cookie) in [("SalesRep", &sales_cookie), ("Auditor", &auditor_cookie)] {
            let (st_forb, forb_res) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/ccb-org/files/{rev_a_id}/redlines"),
                cookie,
                Some(json!({})),
            )
            .await;
            assert_eq!(st_forb, StatusCode::FORBIDDEN, "{label}: {forb_res}");
        }
        let (st_agent, agent_res) = req_json_bearer(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{rev_a_id}/redlines"),
            &agent_tok.raw_token,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_agent, StatusCode::FORBIDDEN, "{agent_res}");

        // Validation guards on authorized Engineer writes.
        let (st_bad_kind, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{rev_a_id}/redlines"),
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "kind": "freehand_doodle",
                "x": 0.25,
                "y": 0.40,
                "text": "Invalid kind"
            })),
        )
        .await;
        assert_eq!(st_bad_kind, StatusCode::UNPROCESSABLE_ENTITY);

        let (st_bad_coord, _) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{rev_a_id}/redlines"),
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "kind": "callout",
                "x": 1.5,
                "y": 0.40,
                "text": "Out of range X"
            })),
        )
        .await;
        assert_eq!(st_bad_coord, StatusCode::UNPROCESSABLE_ENTITY);

        let (st_missing_file, _) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/files/NONEXISTENT-FILE/redlines?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_missing_file, StatusCode::NOT_FOUND);

        // Engineer creates 2 redlines on Rev B (1 revision_cloud linked to ECO-RED-1, 1 dimension_mark).
        let (st_r1, r1_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines"),
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "kind": "revision_cloud",
                "page": 1,
                "x": 0.22,
                "y": 0.35,
                "width": 0.18,
                "height": 0.12,
                "points": [[0.22, 0.35], [0.40, 0.35], [0.40, 0.47], [0.22, 0.47]],
                "label": "REV-B1",
                "text": "Tighten bore tolerance to +/-0.02 mm for bearing press fit",
                "eco_id": "ECO-RED-1",
                "characteristic_no": 1
            })),
        )
        .await;
        assert_eq!(st_r1, StatusCode::CREATED, "{r1_res}");
        assert_eq!(r1_res["data"]["redline"]["status"], "open");
        assert_eq!(r1_res["data"]["redline"]["color"], "#dc2626");
        assert_eq!(r1_res["data"]["redline"]["author_name"], "Kelly Engineer");
        let r1_id = r1_res["data"]["redline_id"].as_str().unwrap().to_string();

        let (st_r2, r2_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines"),
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "kind": "dimension_mark",
                "page": 2,
                "x": 0.65,
                "y": 0.72,
                "label": "Ø12.00 ±0.02",
                "text": "Verify CMM callout on sheet 2",
                "color": "#2563eb",
                "eco_id": "ECO-RED-1"
            })),
        )
        .await;
        assert_eq!(st_r2, StatusCode::CREATED, "{r2_res}");
        let r2_id = r2_res["data"]["redline_id"].as_str().unwrap().to_string();

        // SalesRep attempting PATCH with `{}` MUST get 403 before body parse!
        let (st_patch_forb, _) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines/{r1_id}"),
            &sales_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_patch_forb, StatusCode::FORBIDDEN);

        // QualityInspector resolves r2 with resolution_note -> records human display name!
        let (st_res_ok, res_ok) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines/{r2_id}"),
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "status": "resolved",
                "resolution_note": "CMM inspection plan updated to Rev B"
            })),
        )
        .await;
        assert_eq!(st_res_ok, StatusCode::OK, "{res_ok}");
        assert_eq!(res_ok["data"]["redline"]["status"], "resolved");
        assert_eq!(res_ok["data"]["redline"]["resolved_by_name"], "Quinn QA");
        assert_eq!(
            res_ok["data"]["redline"]["resolution_note"],
            "CMM inspection plan updated to Rev B"
        );
        assert!(res_ok["data"]["redline"]["resolved_at"].is_string());

        // GET redlines with filters + verify counts.
        let (st_list, list_res) = req_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines?company=CCB1&eco_id=ECO-RED-1"),
            &auditor_cookie,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        assert_eq!(list_res["data"]["total"], 2);
        assert_eq!(list_res["data"]["open_count"], 1);
        assert_eq!(list_res["data"]["resolved_count"], 1);
        assert_eq!(list_res["data"]["filename"], "BRACKET-100.pdf");
        assert_eq!(list_res["data"]["revision"], "B");

        let (st_filt, filt_res) = req_json(
            &app,
            Method::GET,
            &format!(
                "/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines?company=CCB1&status=open&kind=revision_cloud&page=1"
            ),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_filt, StatusCode::OK, "{filt_res}");
        assert_eq!(filt_res["data"]["total"], 1);
        assert_eq!(filt_res["data"]["redlines"][0]["redline_id"], r1_id);

        // Add balloons on Rev A (#1, #2, #3) and Rev B (#1 changed, #2 unchanged, #4 added; #3 removed).
        for (fid, bno, x, y, lbl) in [
            (&rev_a_id, 1u32, 20.0, 30.0, "Ø12.00 ±0.05"),
            (&rev_a_id, 2u32, 40.0, 50.0, "R4.0 TYP"),
            (&rev_a_id, 3u32, 60.0, 70.0, "M6x1.0 THRU"),
            (&rev_b_id, 1u32, 20.0, 30.0, "Ø12.00 ±0.02"),
            (&rev_b_id, 2u32, 40.0, 50.0, "R4.0 TYP"),
            (&rev_b_id, 4u32, 75.0, 25.0, "CHAMFER 1x45°"),
        ] {
            let (st_b_add, b_add) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/ccb-org/files/{fid}/balloons"),
                &eng_cookie,
                Some(json!({
                    "company": "CCB1",
                    "balloon_no": bno,
                    "page": 1,
                    "x_pct": x,
                    "y_pct": y,
                    "label": lbl
                })),
            )
            .await;
            assert_eq!(st_b_add, StatusCode::CREATED, "{b_add}");
        }

        // Compare Rev A vs Rev B!
        let (st_cmp, cmp_res) = req_json(
            &app,
            Method::GET,
            &format!(
                "/api/v2/tenants/ccb-org/cad/drawings/compare?company=CCB1&before_file_id={rev_a_id}&after_file_id={rev_b_id}"
            ),
            &auditor_cookie,
            None,
        )
        .await;
        assert_eq!(st_cmp, StatusCode::OK, "{cmp_res}");
        assert_eq!(cmp_res["data"]["content_changed"], true);
        assert_eq!(cmp_res["data"]["before"]["revision"], "A");
        assert_eq!(cmp_res["data"]["after"]["revision"], "B");
        assert_eq!(cmp_res["data"]["before"]["part_id"], "BRACKET-100");
        assert_eq!(
            cmp_res["data"]["after"]["content_url"],
            format!("/api/v2/tenants/ccb-org/files/{rev_b_id}")
        );
        assert_eq!(cmp_res["data"]["balloon_diff"]["changed"].as_array().unwrap().len(), 1);
        assert_eq!(cmp_res["data"]["balloon_diff"]["changed"][0]["balloon_no"], 1);
        assert_eq!(cmp_res["data"]["balloon_diff"]["changed"][0]["changed_fields"][0], "label");
        assert_eq!(cmp_res["data"]["balloon_diff"]["added"].as_array().unwrap().len(), 1);
        assert_eq!(cmp_res["data"]["balloon_diff"]["added"][0]["balloon_no"], 4);
        assert_eq!(cmp_res["data"]["balloon_diff"]["removed"].as_array().unwrap().len(), 1);
        assert_eq!(cmp_res["data"]["balloon_diff"]["removed"][0]["balloon_no"], 3);
        assert_eq!(cmp_res["data"]["balloon_diff"]["unchanged_count"], 1);
        assert_eq!(cmp_res["data"]["redlines"]["open_before_count"], 0);
        assert_eq!(cmp_res["data"]["redlines"]["open_after_count"], 1);
        assert_eq!(cmp_res["data"]["redlines"]["resolved_after_count"], 1);
        assert_eq!(cmp_res["data"]["linked_eco_ids"][0], "ECO-RED-1");
        let summary = cmp_res["data"]["summary"].as_str().unwrap();
        assert!(summary.contains("Rev A -> Rev B"), "{summary}");
        assert!(summary.contains("1 balloon dimension changed"), "{summary}");
        assert!(summary.contains("1 open redline"), "{summary}");

        // DELETE redline -> succeeds for Engineer, 403 for SalesRep, 404 on repeat delete.
        let (st_del_forb, _) = req_json(
            &app,
            Method::DELETE,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines/{r1_id}?company=CCB1"),
            &sales_cookie,
            None,
        )
        .await;
        assert_eq!(st_del_forb, StatusCode::FORBIDDEN);

        let (st_del, del_res) = req_json(
            &app,
            Method::DELETE,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines/{r1_id}?company=CCB1"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::OK, "{del_res}");
        assert_eq!(del_res["data"]["deleted"], true);

        let (st_del2, _) = req_json(
            &app,
            Method::DELETE,
            &format!("/api/v2/tenants/ccb-org/files/{rev_b_id}/redlines/{r1_id}?company=CCB1"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_del2, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn special_order_eco_impact_rollup_and_so_linkage_end_to_end() {
        use bomcad_erp_core::Actor;
        use bomcad_ledger::{LedgerPolicy, LedgerService, MovementRequest};
        use bomcad_master::SalesOrderLineRecord;

        let (state, app, _admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let sales = state
            .auth
            .register_user("sam@ccb.example", "Sam Sales", "SalesPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("audrey@ccb.example", "Audrey Auditor", "AuditPass!2026")
            .unwrap();
        state
            .auth
            .grant_membership(&sales.user_id, "ccb-org", vec![Role::SalesRep], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&auditor.user_id, "ccb-org", vec![Role::Auditor], vec![], vec![])
            .unwrap();
        let sales_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("sam@ccb.example", "SalesPass!2026")
                .unwrap()
                .raw_token
        );
        let auditor_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("audrey@ccb.example", "AuditPass!2026")
                .unwrap()
                .raw_token
        );
        let agent_tok = state
            .auth
            .mint_agent_token(&sales.user_id, "ccb-org", "Sales Agent", vec![], vec![], None)
            .unwrap();

        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        let plant_id = resolve_default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();

        let make_item = |id: &str,
                         name: &str,
                         kind: ItemKind,
                         cost: Decimal,
                         lead_time: u32,
                         plifz: Option<u32>|
         -> ItemRecord {
            let mut plant_mrp = BTreeMap::new();
            if lead_time > 0 || plifz.is_some() {
                plant_mrp.insert(
                    plant_id.as_str().to_string(),
                    PlantMrpSettings {
                        lead_time_days: lead_time,
                        planned_delivery_days: plifz,
                        ..Default::default()
                    },
                );
            }
            ItemRecord {
                id: PartId::new(id),
                company: co.clone(),
                sku: id.to_string(),
                name: name.to_string(),
                description: String::new(),
                kind,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: cost,
                default_sell_price: cost * Decimal::from(2),
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp,
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            }
        };

        db.with_writer_tx(|tx| {
            // Work center: labor $75/hr + overhead $30/hr = $105/hr run; setup $90/hr + overhead $30/hr = $120/hr setup.
            let wc = WorkCenterRecord {
                id: "WC-CNC-01".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                code: "CNC-01".to_string(),
                name: "5-Axis Mill #1".to_string(),
                daily_capacity_minutes: 480,
                shifts_per_day: 1,
                machine_count: 1,
                labor_rate_per_hr: Decimal::from(75),
                setup_rate_per_hr: Some(Decimal::from(90)),
                machine_overhead_rate_per_hr: Decimal::from(30),
                alternate_wc_id: None,
                equipment_ids: Vec::new(),
            };
            let _ = MasterStore::create(tx, &wc)?;

            for item in [
                make_item("VALVE-SO-1", "High-Pressure Valve", ItemKind::Manufactured, Decimal::from(180), 0, None),
                make_item("SEAL-OLD", "Buna-N Seal", ItemKind::Purchased, Decimal::from(5), 5, None),
                make_item("SEAL-VITON", "Viton High-Temp Seal", ItemKind::Purchased, Decimal::from(15), 0, Some(10)),
                make_item("SENSOR-HI", "Pressure Transducer", ItemKind::Purchased, Decimal::from(40), 14, None),
                make_item("STOCKED-PIN", "Dowel Pin 6mm", ItemKind::Purchased, Decimal::from(2), 20, None),
            ] {
                let _ = MasterStore::create(tx, &item)?;
            }

            let bom = BomRecord {
                id: "BOM-VALVE-SO-A".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                parent_item_id: PartId::new("VALVE-SO-1"),
                revision: Revision::new("A"),
                alt_bom: "01".to_string(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![BomLineRecord {
                    component_item_id: PartId::new("SEAL-OLD"),
                    qty_per: Decimal::from(2),
                    unit: Unit::Ea,
                    component_scrap_pct: Decimal::ZERO,
                    is_phantom: false,
                    operation_seq: Some(10),
                    is_optional: false,
                    effective_from: None,
                    effective_to: None,
                    alt_group: None,
                    usage_probability_pct: None,
                    is_co_product: false,
                    is_by_product: false,
                }],
            };
            let _ = MasterStore::create(tx, &bom)?;

            let routing = RoutingRecord {
                id: "RTG-VALVE-SO-A".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                item_id: PartId::new("VALVE-SO-1"),
                revision: Revision::new("A"),
                ops: vec![RoutingOpRecord {
                    op_seq: 10,
                    name: "Machine Valve Body".to_string(),
                    work_center_id: "WC-CNC-01".to_string(),
                    setup_minutes: Decimal::from(30),
                    run_minutes_per_unit: Decimal::from(10),
                    is_outside_process: false,
                    subcontract_vendor_id: None,
                    outside_min_lot_charge: None,
                    outside_per_unit_charge: None,
                    inspection_plan_id: None,
                }],
            };
            let _ = MasterStore::create(tx, &routing)?;

            let cust = CustomerRecord {
                id: CustomerId::new("CUST-AERO"),
                company: co.clone(),
                code: "AERO".to_string(),
                name: "AeroDynamics Defense LLC".to_string(),
                email: Some("buying@aerodynamics.example".to_string()),
                phone: None,
                sms_opt_in: false,
                billing_address: None,
                shipping_address: None,
                payment_terms_days: 30,
                credit_limit: None,
                tax_exempt: false,
                exemption_cert_no: None,
                saved_payment_ref: None,
                properties: Vec::new(),
                credit_hold: false,
                delivery_block: None,
                billing_block: None,
                contacts: Vec::new(),
                customer_tier: None,
                price_list_id: None,
            };
            let _ = MasterStore::create(tx, &cust)?;

            let so_auto = SalesOrderRecord {
                id: "SO-AUTO-1".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                customer_id: CustomerId::new("CUST-AERO"),
                customer_po: Some("PO-AERO-77".to_string()),
                order_date: today,
                requested_date: Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap()),
                currency: Currency::USD,
                payment_terms_days: 30,
                bill_to: None,
                ship_to: None,
                status: SalesOrderStatus::Confirmed,
                lines: vec![SalesOrderLineRecord {
                    line_no: 1,
                    item_id: PartId::new("VALVE-SO-1"),
                    description: "Configured High-Pressure Valve".to_string(),
                    qty_ordered: Decimal::from(10),
                    qty_shipped: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: Decimal::from(500),
                    requested_date: Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap()),
                    wbs_id: None,
                    configuration_json: None,
                    configured_sku: None,
                    configured_file_id: None,
                    is_configured_mto: true,
                    configured_bom_json: None,
                    configured_routing_json: None,
                }],
                delivery_block: None,
                billing_block: None,
                credit_status: None,
                partners: None,
                notes: Vec::new(),
            };
            let _ = MasterStore::create(tx, &so_auto)?;

            let so_explicit = SalesOrderRecord {
                id: "SO-EXPLICIT-2".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                customer_id: CustomerId::new("CUST-AERO"),
                customer_po: Some("PO-AERO-88".to_string()),
                order_date: today,
                requested_date: Some(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
                currency: Currency::USD,
                payment_terms_days: 30,
                bill_to: None,
                ship_to: None,
                status: SalesOrderStatus::InProduction,
                lines: vec![SalesOrderLineRecord {
                    line_no: 1,
                    item_id: PartId::new("CUSTOM-SKID-99"),
                    description: "Custom Hydraulic Skid Special Order".to_string(),
                    qty_ordered: Decimal::from(4),
                    qty_shipped: Decimal::ZERO,
                    unit: Unit::Ea,
                    unit_price: Decimal::from(800),
                    requested_date: Some(NaiveDate::from_ymd_opt(2026, 7, 10).unwrap()),
                    wbs_id: None,
                    configuration_json: None,
                    configured_sku: None,
                    configured_file_id: None,
                    is_configured_mto: false,
                    configured_bom_json: None,
                    configured_routing_json: None,
                }],
                delivery_block: None,
                billing_block: None,
                credit_status: None,
                partners: None,
                notes: Vec::new(),
            };
            let _ = MasterStore::create(tx, &so_explicit)?;
            Ok(())
        })
        .unwrap();

        // Receive 100 unrestricted STOCKED-PINs so its 20-day lead time does NOT cause a material slip!
        let gr = MovementRequest::goods_receipt_po(
            co.clone(),
            plant_id.clone(),
            StorageLocation::new("MAIN"),
            PartId::new("STOCKED-PIN"),
            Qty::new(Decimal::from(100), Unit::Ea),
            Decimal::from(2),
            today,
            "PO-PIN-SEED",
        );
        LedgerService::post_movement(
            db.as_ref(),
            &Actor::system_admin("seed"),
            &LedgerPolicy::new(Currency::USD),
            gr,
        )
        .unwrap();

        // Create ECO-SO-01 with BOM changes (+$64.00/unit) and routing change (+$120/batch setup, +$42.00/unit labor).
        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-SO-01",
                "part_id": "VALVE-SO-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Upgrade to Viton seal + transducer port",
                "bom_changes": [
                    {
                        "action": "replace_part",
                        "part_id": "SEAL-OLD",
                        "replacement_part_id": "SEAL-VITON"
                    },
                    {
                        "action": "add",
                        "part_id": "SENSOR-HI",
                        "qty_per": "1"
                    },
                    {
                        "action": "add",
                        "part_id": "STOCKED-PIN",
                        "qty_per": "2"
                    }
                ],
                "routing_changes": [
                    {
                        "action": "add",
                        "seq": 20,
                        "op_name": "Viton Groove & Sensor Bore",
                        "work_center": "WC-CNC-01",
                        "setup_min": "60",
                        "run_min_per_unit": "24"
                    }
                ]
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        // RBAC before JSON parse on link-sales-order: Auditor & Agent MUST get 403 on empty `{}`!
        let (st_aud_forb, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SO-01/link-sales-order",
            &auditor_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_aud_forb, StatusCode::FORBIDDEN);

        let (st_ag_forb, _) = req_json_bearer(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SO-01/link-sales-order",
            &agent_tok.raw_token,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_ag_forb, StatusCode::FORBIDDEN);

        // SalesRep explicitly links SO-EXPLICIT-2 with customer_notified = true!
        let (st_link, link_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SO-01/link-sales-order",
            &sales_cookie,
            Some(json!({
                "company": "CCB1",
                "sales_order_id": "SO-EXPLICIT-2",
                "reason": "Customer requested Viton upgrade on custom skid",
                "customer_notified": true
            })),
        )
        .await;
        assert_eq!(st_link, StatusCode::OK, "{link_res}");
        assert_eq!(link_res["data"]["linked_by_name"], "Sam Sales");
        assert_eq!(link_res["data"]["sales_order_id"], "SO-EXPLICIT-2");

        // Fetch standalone /special-order-impact AND embedded in /detail and assert exact financial + schedule math!
        let (st_imp, imp_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SO-01/special-order-impact?company=CCB1",
            &auditor_cookie,
            None,
        )
        .await;
        assert_eq!(st_imp, StatusCode::OK, "{imp_res}");

        let (st_det, det_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SO-01/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det, StatusCode::OK, "{det_res}");
        assert_eq!(imp_res["data"], det_res["data"]["special_order_impact"]);

        let impact = &imp_res["data"];
        assert_eq!(impact["material_cost_delta_per_unit"], "64.00");
        assert_eq!(impact["labor_cost_delta_per_unit"], "42.00");
        assert_eq!(impact["setup_cost_delta_per_batch"], "120.00");
        assert_eq!(impact["total_impacted_sales_orders"], 2);
        assert_eq!(impact["total_cost_delta_across_orders"], "1724.00");
        assert_eq!(impact["max_delivery_slip_days"], 15);

        let orders = impact["impacted_sales_orders"].as_array().unwrap();
        assert_eq!(orders.len(), 2);

        // SO-AUTO-1 (due 2026-07-01, qty 10): mat $640 + labor $420 + setup $120 = $1180, slip 14d mat + 1d routing = 15d -> 2026-07-16.
        assert_eq!(orders[0]["sales_order_id"], "SO-AUTO-1");
        assert_eq!(orders[0]["customer_name"], "AeroDynamics Defense LLC");
        assert_eq!(orders[0]["customer_po_number"], "PO-AERO-77");
        assert_eq!(orders[0]["link_source"], "auto_bom_match");
        assert_eq!(orders[0]["is_special_order"], true);
        assert_eq!(orders[0]["impacted_qty"], "10");
        assert_eq!(orders[0]["order_total"], "5000.00");
        assert_eq!(orders[0]["material_cost_delta_extended"], "640.00");
        assert_eq!(orders[0]["labor_cost_delta_extended"], "420.00");
        assert_eq!(orders[0]["setup_cost_delta"], "120.00");
        assert_eq!(orders[0]["total_cost_delta"], "1180.00");
        assert_eq!(orders[0]["margin_delta"], "-1180.00");
        assert_eq!(orders[0]["original_promised_date"], "2026-07-01");
        assert_eq!(orders[0]["delivery_slip_days"], 15);
        assert_eq!(orders[0]["revised_projected_ship_date"], "2026-07-16");
        assert_eq!(orders[0]["customer_notified"], false);

        // SO-EXPLICIT-2 (due 2026-07-10, qty 4): mat $256 + labor $168 + setup $120 = $544, slip 14d + 1d = 15d -> 2026-07-25.
        assert_eq!(orders[1]["sales_order_id"], "SO-EXPLICIT-2");
        assert_eq!(orders[1]["link_source"], "explicit");
        assert_eq!(orders[1]["is_special_order"], true);
        assert_eq!(orders[1]["impacted_qty"], "4");
        assert_eq!(orders[1]["order_total"], "3200.00");
        assert_eq!(orders[1]["material_cost_delta_extended"], "256.00");
        assert_eq!(orders[1]["labor_cost_delta_extended"], "168.00");
        assert_eq!(orders[1]["setup_cost_delta"], "120.00");
        assert_eq!(orders[1]["total_cost_delta"], "544.00");
        assert_eq!(orders[1]["margin_delta"], "-544.00");
        assert_eq!(orders[1]["original_promised_date"], "2026-07-10");
        assert_eq!(orders[1]["delivery_slip_days"], 15);
        assert_eq!(orders[1]["revised_projected_ship_date"], "2026-07-25");
        assert_eq!(orders[1]["customer_notified"], true);
        assert_eq!(orders[1]["linked_by_name"], "Sam Sales");
    }

    #[tokio::test]
    async fn push_work_orders_hydrates_single_bom_revision_without_doubling_components() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        let plant_id = resolve_default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();
        let yesterday = today.pred_opt().unwrap_or(today);

        // Seed both Rev A and Rev B BOMs for the same parent item plus an unhydrated Rev A WO.
        db.with_writer_tx(|tx| {
            let bom_a = BomRecord {
                id: "BOM-HYD-REV-A".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                parent_item_id: PartId::new("HYD-MANIFOLD"),
                revision: Revision::new("A"),
                alt_bom: "01".to_string(),
                valid_from: None,
                valid_to: Some(yesterday),
                base_qty: Decimal::ONE,
                lines: vec![
                    BomLineRecord {
                        component_item_id: PartId::new("ORING-OLD"),
                        qty_per: Decimal::from(2),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(10),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    },
                    BomLineRecord {
                        component_item_id: PartId::new("BOLT-M8"),
                        qty_per: Decimal::from(4),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(20),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    },
                ],
            };
            let bom_b = BomRecord {
                id: "BOM-HYD-REV-B".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                parent_item_id: PartId::new("HYD-MANIFOLD"),
                revision: Revision::new("B"),
                alt_bom: "01".to_string(),
                valid_from: Some(today),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![
                    BomLineRecord {
                        component_item_id: PartId::new("ORING-VITON"),
                        qty_per: Decimal::from(2),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(10),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    },
                    BomLineRecord {
                        component_item_id: PartId::new("BOLT-M8"),
                        qty_per: Decimal::from(4),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(20),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    },
                ],
            };
            let _ = MasterStore::create(tx, &bom_a)?;
            let _ = MasterStore::create(tx, &bom_b)?;

            let wo = WorkOrderRecord {
                id: "WO-HYD-SINGLE".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                item_id: PartId::new("HYD-MANIFOLD"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(3),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: None,
                routing_id: None,
                start_date: today,
                due_date: today + Duration::days(7),
                status: MasterWorkOrderStatus::Released,
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".to_string(),
                is_rush: false,
                components: Vec::new(),
            };
            let _ = MasterStore::create(tx, &wo)?;
            Ok(())
        })
        .unwrap();

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Single-Stage Hyd WF",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-HYD-01",
                "part_id": "HYD-MANIFOLD",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Swap manifold o-ring to Viton",
                "workflow_id": wf_id,
                "bom_changes": [{
                    "action": "replace_part",
                    "part_id": "ORING-OLD",
                    "replacement_part_id": "ORING-VITON",
                    "qty_per": "2"
                }]
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");
        assert_eq!(eco_res["data"]["eco_id"], "ECO-HYD-01");
        assert_eq!(eco_res["data"]["eco"]["eco_id"], "ECO-HYD-01");

        let (st_sub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-HYD-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK);

        let (st_sg, sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-HYD-01/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_sg, StatusCode::OK, "{sg_res}");
        assert_eq!(sg_res["data"]["eco"]["status"], "approved");

        let (st_push, push_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-HYD-01/push-work-orders",
            &planner_cookie,
            Some(json!({
                "company": "CCB1",
                "work_order_ids": ["WO-HYD-SINGLE"]
            })),
        )
        .await;
        assert_eq!(st_push, StatusCode::OK, "{push_res}");

        let updated_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-HYD-SINGLE"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(updated_wo.components.len(), 2);
        let bolt_count = updated_wo
            .components
            .iter()
            .filter(|c| c.part_id.as_str() == "BOLT-M8")
            .count();
        assert_eq!(bolt_count, 1);
        let oring = updated_wo
            .components
            .iter()
            .find(|c| c.part_id.as_str() == "ORING-VITON")
            .expect("replaced o-ring component");
        assert_eq!(oring.qty_required, Decimal::from(6));
    }

    #[tokio::test]
    async fn checklist_linked_fit_rule_gate_fails_closed_until_passing_run_on_after_file() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        db.upsert_cad_fit_rule(&CadFitRuleRow {
            rule_id: "FITRULE-LINKED-01".to_string(),
            company: co.clone(),
            part_id: "GEARBOX-9".to_string(),
            name: "Pinion to Housing Clearance".to_string(),
            solid_a: "pinion".to_string(),
            solid_b: "housing".to_string(),
            min_clearance_mm: 0.4,
            max_clearance_mm: None,
            gate_eco: false,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Fit-Gated CCB Workflow",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [{
                    "label": "Confirm pinion clearance fit rule",
                    "required": true,
                    "linked_rule_id": "FITRULE-LINKED-01"
                }],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Create ECO without after_file_id -> submit fails closed with 422 VALIDATION_ERROR.
        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-LINKFIT-01",
                "part_id": "GEARBOX-9",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Widen pinion housing bore",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_sub_nocad, sub_nocad_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LINKFIT-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub_nocad, StatusCode::UNPROCESSABLE_ENTITY, "{sub_nocad_res}");
        assert_eq!(sub_nocad_res["error"]["code"], "VALIDATION_ERROR");

        // Attach after_file_id with a failing fit run -> submit still fails closed.
        let (st_patch, patch_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LINKFIT-01",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "after_file_id": "FILE-GB9-REVB"
            })),
        )
        .await;
        assert_eq!(st_patch, StatusCode::OK, "{patch_res}");

        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-GB9-CLASH".to_string(),
            company: co.clone(),
            file_id: "FILE-GB9-REVB".to_string(),
            part_id: "GEARBOX-9".to_string(),
            verdict: "fail".to_string(),
            results_json: json!({
                "kind": "fit_rules_run",
                "results": [{
                    "rule_id": "FITRULE-LINKED-01",
                    "passed": false,
                    "state": "clashes",
                    "error": "0.12 mm interference detected"
                }]
            })
            .to_string(),
            created_at: Utc::now().to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_sub_clash, sub_clash_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LINKFIT-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub_clash, StatusCode::UNPROCESSABLE_ENTITY, "{sub_clash_res}");
        assert_eq!(sub_clash_res["error"]["code"], "VALIDATION_ERROR");

        // Record a passing fit run on FILE-GB9-REVB -> submit succeeds.
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-GB9-PASS".to_string(),
            company: co,
            file_id: "FILE-GB9-REVB".to_string(),
            part_id: "GEARBOX-9".to_string(),
            verdict: "pass".to_string(),
            results_json: json!({
                "kind": "fit_rules_run",
                "results": [{
                    "rule_id": "FITRULE-LINKED-01",
                    "passed": true,
                    "state": "fits"
                }]
            })
            .to_string(),
            created_at: (Utc::now() + Duration::seconds(2)).to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_sub_ok, sub_ok_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-LINKFIT-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub_ok, StatusCode::OK, "{sub_ok_res}");
        assert_eq!(sub_ok_res["data"]["eco"]["status"], "in_review");
    }

    #[tokio::test]
    async fn ecm_workflows_audit_returns_chronological_history_with_actor_names() {
        let (_state, app, _admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let (st_c, c_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Audit Trail Workflow",
                "lane": "standard_ccb",
                "sla_hours": 24,
                "stages": [{
                    "stage_id": "stage-1",
                    "name": "Eng Check",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer"],
                    "min_approvals": 1,
                    "sla_hours": 24
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{c_res}");
        let wf_id = c_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_u, u_res) = req_json(
            &app,
            Method::PUT,
            &format!("/api/v2/tenants/ccb-org/ecm/workflows/{wf_id}"),
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Audit Trail Workflow Revised",
                "lane": "standard_ccb",
                "sla_hours": 48,
                "stages": [{
                    "stage_id": "stage-1",
                    "name": "Eng Check",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer"],
                    "min_approvals": 1,
                    "sla_hours": 48
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_u, StatusCode::OK, "{u_res}");

        let (st_d, d_res) = req_json(
            &app,
            Method::DELETE,
            &format!("/api/v2/tenants/ccb-org/ecm/workflows/{wf_id}?company=CCB1"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_d, StatusCode::OK, "{d_res}");

        let (st_a, a_res) = req_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ccb-org/ecm/workflows/audit?company=CCB1&workflow_id={wf_id}"),
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_a, StatusCode::OK, "{a_res}");
        let entries = a_res["data"]["audit"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0]["action"], "created");
        assert_eq!(entries[0]["version"], 1);
        assert_eq!(entries[0]["actor_name"], "Kelly Engineer");
        assert_eq!(entries[1]["action"], "updated");
        assert_eq!(entries[1]["version"], 2);
        let changed: Vec<&str> = entries[1]["changed_fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(changed.contains(&"name"), "{changed:?}");
        assert!(changed.contains(&"sla_hours"), "{changed:?}");
        assert_eq!(entries[2]["action"], "deleted");
    }

    #[tokio::test]
    async fn overdue_ccb_stage_emits_idempotent_escalation_hub_ticket() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "QA SLA Monitored CCB",
                "lane": "quality_capa_fix",
                "stages": [{
                    "stage_id": "stage-qa-sla",
                    "name": "Quality Review",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["quality_inspector", "admin"],
                    "min_approvals": 1,
                    "sla_hours": 4,
                    "escalation_role": "admin"
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Seed an in_review ECO entered 48 hours ago against the 4-hour Quality SLA.
        let overdue_eco = EcoRecord {
            eco_id: "ECO-SLA-ESC-1".to_string(),
            company: co.clone(),
            part_id: PartId::new("VALVE-SLA-1"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "Tighten seal seat tolerance".to_string(),
            reason: Some("quality_defect".to_string()),
            status: "in_review".to_string(),
            process_kind: Some("subtractive_cnc".to_string()),
            before_file_id: None,
            after_file_id: None,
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
            workflow_id: Some(wf_id),
            lane: Some("quality_capa_fix".to_string()),
            priority: Some("high".to_string()),
            assignee: None,
            due_date: None,
            external_issue_key: None,
            drafted_by: Some("eng".to_string()),
            rejected_reason: None,
            changes_requested_note: None,
            created_at: Some((Utc::now() - Duration::hours(48)).to_rfc3339()),
        };
        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &overdue_eco))
            .unwrap();

        // Repeated detail fetches create only one Escalations Hub ticket.
        for _ in 0..2 {
            let (st_det, det_res) = req_json(
                &app,
                Method::GET,
                "/api/v2/tenants/ccb-org/ecm/ecos/ECO-SLA-ESC-1/detail?company=CCB1",
                &admin_cookie,
                None,
            )
            .await;
            assert_eq!(st_det, StatusCode::OK, "{det_res}");
            assert_eq!(det_res["data"]["sla"]["is_overdue"], true);
            assert_eq!(
                det_res["data"]["sla"]["escalation_id"],
                "ESC-ECO-ECO-SLA-ESC-1-S1"
            );
        }

        let (st_esc, esc_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/escalations?company=CCB1",
            &admin_cookie,
            None,
        )
        .await;
        assert_eq!(st_esc, StatusCode::OK, "{esc_res}");
        let matching: Vec<&Value> = esc_res["data"]["escalations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["id"] == "ESC-ECO-ECO-SLA-ESC-1-S1")
            .collect();
        assert_eq!(matching.len(), 1, "{esc_res}");
        assert_eq!(matching[0]["department"], "quality");
        assert_eq!(matching[0]["assignee_role"], "Admin");
        assert_eq!(matching[0]["entity_kind"], "eco");
        assert_eq!(matching[0]["entity_id"], "ECO-SLA-ESC-1");
    }

    #[tokio::test]
    async fn draft_eco_signoff_is_rejected_and_substantive_edits_supersede_stale_approvals() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Single Stage Review",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering Review",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-DRAFT-LOCK-1",
                "part_id": "VALVE-LOCK-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Increase housing wall thickness",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        // Signing off a draft ECO returns 409 Conflict.
        let (st_draft_sg, draft_sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-LOCK-1/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_draft_sg, StatusCode::CONFLICT, "{draft_sg_res}");
        assert!(
            draft_sg_res["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("ECO must be submitted for review before CCB sign-off"),
            "{draft_sg_res}"
        );

        // Substantive PATCH in draft supersedes any stale approved signoff rows.
        db.insert_eco_signoff(&EcoSignoffRow {
            id: "SGN-STALE-PATCH".to_string(),
            eco_id: "ECO-DRAFT-LOCK-1".to_string(),
            company: co.clone(),
            stage_id: "stage-eng".to_string(),
            stage_name: "Engineering Review".to_string(),
            role: "engineer".to_string(),
            actor_id: "kelly".to_string(),
            actor_name: "Kelly Engineer".to_string(),
            decision: "approved".to_string(),
            comment: None,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

        let (st_patch, patch_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-LOCK-1",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "title": "Increase housing wall thickness to 8 mm"
            })),
        )
        .await;
        assert_eq!(st_patch, StatusCode::OK, "{patch_res}");
        assert_eq!(patch_res["data"]["superseded_signoffs"], 1);
        let after_patch = db.list_eco_signoffs(&co, "ECO-DRAFT-LOCK-1").unwrap();
        assert_eq!(after_patch[0].decision, "superseded");

        // Submitting from draft into in_review also supersedes stale approved signoffs.
        db.insert_eco_signoff(&EcoSignoffRow {
            id: "SGN-STALE-SUBMIT".to_string(),
            eco_id: "ECO-DRAFT-LOCK-1".to_string(),
            company: co.clone(),
            stage_id: "stage-eng".to_string(),
            stage_name: "Engineering Review".to_string(),
            role: "engineer".to_string(),
            actor_id: "kelly".to_string(),
            actor_name: "Kelly Engineer".to_string(),
            decision: "approved".to_string(),
            comment: None,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-LOCK-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");
        assert_eq!(sub_res["data"]["superseded_signoffs"], 1);
        let after_sub = db.list_eco_signoffs(&co, "ECO-DRAFT-LOCK-1").unwrap();
        assert!(after_sub.iter().all(|s| s.decision == "superseded"));

        // Fresh sign-off while in_review succeeds and transitions to approved.
        let (st_ok_sg, ok_sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-LOCK-1/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_ok_sg, StatusCode::OK, "{ok_sg_res}");
        assert_eq!(ok_sg_res["data"]["eco"]["status"], "approved");

        // Signing off an already-approved ECO returns 409 Conflict.
        let (st_dup_sg, dup_sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-LOCK-1/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_dup_sg, StatusCode::CONFLICT, "{dup_sg_res}");
    }

    #[tokio::test]
    async fn multi_dept_ccb_signoff_allows_stage_roles_and_blocks_auditor_agent_and_mismatches() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let shop = state
            .auth
            .register_user("shane@ccb.example", "Shane ShopFloor", "ShopPass!2026")
            .unwrap();
        let sales = state
            .auth
            .register_user("sam@ccb.example", "Sam Sales", "SalesPass!2026")
            .unwrap();
        let acct = state
            .auth
            .register_user("alice@ccb.example", "Alice Accountant", "AcctPass!2026")
            .unwrap();
        let auditor = state
            .auth
            .register_user("audrey@ccb.example", "Audrey Auditor", "AuditPass!2026")
            .unwrap();

        state
            .auth
            .grant_membership(
                &shop.user_id,
                "ccb-org",
                vec![Role::ShopFloorOperator],
                vec![],
                vec![],
            )
            .unwrap();
        state
            .auth
            .grant_membership(&sales.user_id, "ccb-org", vec![Role::SalesRep], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&acct.user_id, "ccb-org", vec![Role::Accountant], vec![], vec![])
            .unwrap();
        state
            .auth
            .grant_membership(&auditor.user_id, "ccb-org", vec![Role::Auditor], vec![], vec![])
            .unwrap();

        let shop_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("shane@ccb.example", "ShopPass!2026")
                .unwrap()
                .raw_token
        );
        let sales_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("sam@ccb.example", "SalesPass!2026")
                .unwrap()
                .raw_token
        );
        let acct_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("alice@ccb.example", "AcctPass!2026")
                .unwrap()
                .raw_token
        );
        let auditor_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("audrey@ccb.example", "AuditPass!2026")
                .unwrap()
                .raw_token
        );
        let agent_tok = state
            .auth
            .mint_agent_token(&shop.user_id, "ccb-org", "CCB Agent", vec![], vec![], None)
            .unwrap();

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Cross-Department CCB",
                "lane": "standard_ccb",
                "stages": [
                    {
                        "stage_id": "stage-shop",
                        "name": "Shop Floor Readiness",
                        "order": 1,
                        "mode": "parallel",
                        "roles": ["shop_floor_operator"],
                        "min_approvals": 1
                    },
                    {
                        "stage_id": "stage-commercial",
                        "name": "Commercial Impact",
                        "order": 1,
                        "mode": "parallel",
                        "roles": ["sales_rep"],
                        "min_approvals": 1
                    },
                    {
                        "stage_id": "stage-finance",
                        "name": "Cost Accounting Sign-Off",
                        "order": 2,
                        "mode": "sequential",
                        "roles": ["accountant"],
                        "min_approvals": 1
                    }
                ],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-XDEPT-1",
                "part_id": "MANIFOLD-X",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Cross-department manifold cutover",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-XDEPT-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");

        // Auditor and Agent are rejected before JSON body parsing with 403 Forbidden.
        let (st_aud, aud_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-XDEPT-1/signoff",
            &auditor_cookie,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_aud, StatusCode::FORBIDDEN, "{aud_res}");

        let (st_ag, ag_res) = req_json_bearer(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-XDEPT-1/signoff",
            &agent_tok.raw_token,
            Some(json!({})),
        )
        .await;
        assert_eq!(st_ag, StatusCode::FORBIDDEN, "{ag_res}");

        // SalesRep cannot sign the shop-floor stage.
        let (st_mismatch, mismatch_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-XDEPT-1/signoff",
            &sales_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-shop",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_mismatch, StatusCode::FORBIDDEN, "{mismatch_res}");

        // ShopFloorOperator, SalesRep, and Accountant each sign their matching stage.
        for (stage, cookie) in [
            ("stage-shop", &shop_cookie),
            ("stage-commercial", &sales_cookie),
            ("stage-finance", &acct_cookie),
        ] {
            let (st_sg, sg_res) = req_json(
                &app,
                Method::POST,
                "/api/v2/tenants/ccb-org/ecm/ecos/ECO-XDEPT-1/signoff",
                cookie,
                Some(json!({
                    "company": "CCB1",
                    "stage_id": stage,
                    "decision": "approved"
                })),
            )
            .await;
            assert_eq!(st_sg, StatusCode::OK, "stage {stage}: {sg_res}");
        }

        let (st_det, det_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-XDEPT-1/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det, StatusCode::OK, "{det_res}");
        assert_eq!(det_res["data"]["eco"]["status"], "approved");
    }

    #[tokio::test]
    async fn eco_required_artifact_gates_enforce_all_six_artifact_types() {
        let (state, app, admin_cookie, eng_cookie, qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Full Six-Artifact Gate Workflow",
                "lane": "quality_capa_fix",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": [
                    "cad_model",
                    "drawing_pdf",
                    "fit_check",
                    "ncr_record",
                    "capa_record",
                    "inspection_plan"
                ]
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Open a real NCR and spawn an ECO linked only to that NCR (no CAPA yet).
        let (st_ncr, ncr_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/quality/ncrs",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "part_id": "VALVE-ART-6",
                "severity": "major",
                "description": "Out-of-round spool bore"
            })),
        )
        .await;
        assert_eq!(st_ncr, StatusCode::CREATED, "{ncr_res}");
        let ncr_id = ncr_res["data"]["ncr"]["ncr_id"].as_str().unwrap().to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/quality/ncrs/{ncr_id}/spawn-eco"),
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-ART-6",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        // A passing fit run on an unrelated older file does not satisfy fit_check without after_file_id.
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-OLD-REVA".to_string(),
            company: co.clone(),
            file_id: "FILE-OLD-REVA".to_string(),
            part_id: "VALVE-ART-6".to_string(),
            verdict: "pass".to_string(),
            results_json: json!({ "kind": "clash_scan", "clash_count": 0 }).to_string(),
            created_at: Utc::now().to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");

        let (st_sg, sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_sg, StatusCode::OK, "{sg_res}");
        assert_eq!(sg_res["data"]["auto_approved"], false);

        // ncr_record is satisfied, while the other 5 gates (including capa_record) fail closed.
        let missing: Vec<&str> = sg_res["data"]["missing_required_artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(!missing.contains(&"ncr_record"), "{missing:?}");
        for expected in [
            "cad_model",
            "drawing_pdf",
            "fit_check",
            "capa_record",
            "inspection_plan",
        ] {
            assert!(missing.contains(&expected), "missing {expected} in {missing:?}");
        }

        // Request changes to attach after_file_id, then add all remaining 5 artifacts.
        let (st_rc, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6/request-changes",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "note": "Attach revised CAD, drawing, fit check, CAPA, and inspection plan" })),
        )
        .await;
        assert_eq!(st_rc, StatusCode::OK);

        let (st_cad, cad_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-ART-6_RevB.mesh",
                "mime_type": "application/octet-stream",
                "content_base64": "TUVTSF9SRVZCXw==",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-ART-6",
                "eco_id": "ECO-ART-6"
            })),
        )
        .await;
        assert_eq!(st_cad, StatusCode::CREATED, "{cad_res}");
        let after_file_id = cad_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_pdf, pdf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-ART-6_RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-ART-6",
                "eco_id": "ECO-ART-6"
            })),
        )
        .await;
        assert_eq!(st_pdf, StatusCode::CREATED, "{pdf_res}");

        let (st_patch, patch_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "after_file_id": after_file_id
            })),
        )
        .await;
        assert_eq!(st_patch, StatusCode::OK, "{patch_res}");

        // A failing fit run on after_file_id still blocks fit_check.
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-ART6-FAIL".to_string(),
            company: co.clone(),
            file_id: after_file_id.clone(),
            part_id: "VALVE-ART-6".to_string(),
            verdict: "fail".to_string(),
            results_json: json!({ "kind": "clash_scan", "clash_count": 1 }).to_string(),
            created_at: Utc::now().to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_capa, capa_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/quality/capas",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "ncr_id": ncr_id,
                "linked_eco_id": "ECO-ART-6",
                "root_cause": "Bore honing spindle runout",
                "corrective_action": "Rebuild spindle and verify bore concentricity"
            })),
        )
        .await;
        assert_eq!(st_capa, StatusCode::CREATED, "{capa_res}");

        let (st_plan, plan_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/quality/plans",
            &qa_cookie,
            Some(json!({
                "company": "CCB1",
                "part_id": "VALVE-ART-6",
                "revision": "B",
                "stage": "final_fat",
                "title": "Valve Rev B Bore Inspection Plan",
                "characteristics": [{
                    "id": "CH-BORE",
                    "label": "Spool Bore Diameter",
                    "nominal_mm": "36.00",
                    "tol_plus_mm": "0.02",
                    "tol_minus_mm": "0.02"
                }]
            })),
        )
        .await;
        assert_eq!(st_plan, StatusCode::CREATED, "{plan_res}");

        let (st_resub, resub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_resub, StatusCode::OK, "{resub_res}");

        let (st_sg2, sg2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_sg2, StatusCode::OK, "{sg2_res}");
        assert_eq!(sg2_res["data"]["auto_approved"], false);
        assert_eq!(sg2_res["data"]["missing_required_artifacts"], json!(["fit_check"]));

        // Recording a newer passing fit run on after_file_id unblocks approval.
        db.insert_cad_fit_run(&CadFitRunRow {
            run_id: "FITRUN-ART6-PASS".to_string(),
            company: co,
            file_id: after_file_id,
            part_id: "VALVE-ART-6".to_string(),
            verdict: "pass".to_string(),
            results_json: json!({ "kind": "clash_scan", "clash_count": 0 }).to_string(),
            created_at: (Utc::now() + Duration::seconds(2)).to_rfc3339(),
            actor_id: "kelly".to_string(),
        })
        .unwrap();

        let (st_app, app_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-ART-6/approve",
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_app, StatusCode::OK, "{app_res}");
        assert_eq!(app_res["data"]["eco"]["status"], "approved");
    }

    #[tokio::test]
    async fn push_work_orders_merges_ops_engine_issued_wip_before_cutover() {
        use bomcad_erp_core::{Actor, BusinessCalendar};
        use bomcad_ops::{
            ComponentReservation, CreateWorkOrderInput, KitIssueLine, Routing, RoutingId,
            RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind,
        };

        let (state, app, admin_cookie, eng_cookie, _qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        let plant_id = resolve_default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();

        db.with_writer_tx(|tx| {
            let bom_a = BomRecord {
                id: "BOM-OPSWIP-A".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                parent_item_id: PartId::new("VALVE-OPSWIP"),
                revision: Revision::new("A"),
                alt_bom: "01".to_string(),
                valid_from: None,
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![BomLineRecord {
                    component_item_id: PartId::new("SEAL-OLD"),
                    qty_per: Decimal::from(1),
                    unit: Unit::Ea,
                    component_scrap_pct: Decimal::ZERO,
                    is_phantom: false,
                    operation_seq: Some(10),
                    is_optional: false,
                    effective_from: None,
                    effective_to: None,
                    alt_group: None,
                    usage_probability_pct: None,
                    is_co_product: false,
                    is_by_product: false,
                }],
            };
            let _ = MasterStore::create(tx, &bom_a)?;

            // MasterStore WO starts with empty components while OpsEngine holds issued 261 WIP.
            let wo = WorkOrderRecord {
                id: "WO-OPSWIP-1".to_string(),
                company: co.clone(),
                plant_id: plant_id.clone(),
                item_id: PartId::new("VALVE-OPSWIP"),
                revision: Revision::new("A"),
                qty_ordered: Decimal::from(10),
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: None,
                wbs_id: None,
                bom_id: Some("BOM-OPSWIP-A".to_string()),
                routing_id: Some("RT-OPSWIP-A".to_string()),
                start_date: today,
                due_date: today + Duration::days(7),
                status: MasterWorkOrderStatus::Released,
                cad_commit: None,
                quoted_total: None,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: "normal".to_string(),
                is_rush: false,
                components: Vec::new(),
            };
            let _ = MasterStore::create(tx, &wo)?;
            Ok(())
        })
        .unwrap();

        let sys_actor = Actor::system_admin("seed");
        let mut ops = OpsEngine::new("test-ops-wip");
        ops.register_work_center(WorkCenter {
            id: WorkCenterId::new("WC-OPSWIP"),
            plant: plant_id.clone(),
            name: "Assembly Cell".to_string(),
            kind: WorkCenterKind::Assembly,
            daily_capacity_minutes: 480,
            labor_rate_per_hr: Decimal::from(60),
            machine_rate_per_hr: Decimal::from(30),
            currency: Currency::USD,
            cost_center: None,
            calendar: BusinessCalendar::standard_mon_fri("STD"),
        })
        .unwrap();
        ops.register_routing(Routing {
            id: RoutingId::new("RT-OPSWIP-A"),
            part_id: PartId::new("VALVE-OPSWIP"),
            revision: Revision::new("A"),
            plant: plant_id.clone(),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::new("WC-OPSWIP"),
                description: "Assemble valve".to_string(),
                setup_minutes: Decimal::from(15),
                run_minutes_per_unit: Decimal::from(10),
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        })
        .unwrap();
        let wo_id = WorkOrderId::new("WO-OPSWIP-1");
        ops.create_work_order(
            db.as_ref(),
            &sys_actor,
            CreateWorkOrderInput {
                id: wo_id.clone(),
                company: co.clone(),
                plant: plant_id.clone(),
                part_id: PartId::new("VALVE-OPSWIP"),
                revision: Revision::new("A"),
                planned_qty: Qty::new(Decimal::from(10), Unit::Ea),
                routing_id: RoutingId::new("RT-OPSWIP-A"),
                wbs_id: None,
                currency: Currency::USD,
                functional_currency: Currency::USD,
                fx_rate: Decimal::ONE,
                standard_unit_cost: Some(Decimal::from(100)),
                planned_start: today,
                planned_due: today + Duration::days(7),
                git_commit: None,
                reservations: vec![ComponentReservation {
                    part_id: PartId::new("SEAL-OLD"),
                    required_qty: Qty::new(Decimal::from(10), Unit::Ea),
                    issued_qty: Decimal::ZERO,
                    unit_standard_cost: Decimal::from(5),
                    storage_location: StorageLocation::new("MAIN"),
                    backflush: false,
                }],
            },
        )
        .unwrap();
        ops.release_work_order(db.as_ref(), &sys_actor, &wo_id, today)
            .unwrap();
        ops.issue_kit(
            db.as_ref(),
            &sys_actor,
            &wo_id,
            today,
            Some(vec![KitIssueLine {
                part_id: PartId::new("SEAL-OLD"),
                qty: Decimal::from(4),
                actual_unit_cost: None,
            }]),
        )
        .unwrap();

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "WIP Cutover WF",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-OPSWIP-1",
                "part_id": "VALVE-OPSWIP",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Replace Buna-N seal with Viton",
                "workflow_id": wf_id,
                "bom_changes": [{
                    "action": "replace_part",
                    "part_id": "SEAL-OLD",
                    "replacement_part_id": "SEAL-FKM",
                    "qty_per": "1"
                }]
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_sub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPSWIP-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK);

        let (st_sg, sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPSWIP-1/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_sg, StatusCode::OK, "{sg_res}");
        assert_eq!(sg_res["data"]["eco"]["status"], "approved");

        let (st_push, push_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPSWIP-1/push-work-orders",
            &planner_cookie,
            Some(json!({
                "company": "CCB1",
                "work_order_ids": ["WO-OPSWIP-1"]
            })),
        )
        .await;
        assert_eq!(st_push, StatusCode::OK, "{push_res}");
        assert_eq!(
            push_res["data"]["wip_cutover_warnings"].as_array().unwrap().len(),
            1,
            "{push_res}"
        );

        let updated_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-OPSWIP-1"))
            .unwrap()
            .unwrap()
            .data;
        let old_seal = updated_wo
            .components
            .iter()
            .find(|c| c.part_id.as_str() == "SEAL-OLD")
            .expect("issued SEAL-OLD line preserved");
        assert_eq!(old_seal.qty_issued, Decimal::from(4));
        assert_eq!(old_seal.qty_required, Decimal::from(4));
        let new_seal = updated_wo
            .components
            .iter()
            .find(|c| c.part_id.as_str() == "SEAL-FKM")
            .expect("replacement SEAL-FKM line appended");
        assert_eq!(new_seal.qty_issued, Decimal::ZERO);
        assert_eq!(new_seal.qty_required, Decimal::from(6));

        // Replaying OpsEngine after wo.components_updated retains the 4 issued units.
        let mut replayed = OpsEngine::new("test-ops-replay");
        replayed
            .replay_orders_from_store(db.as_ref(), Some(&co))
            .unwrap();
        let replayed_wo = replayed.work_order(&wo_id).expect("replayed work order");
        let replayed_old = replayed_wo
            .reservations
            .iter()
            .find(|r| r.part_id.as_str() == "SEAL-OLD")
            .expect("replayed SEAL-OLD reservation");
        assert_eq!(replayed_old.issued_qty, Decimal::from(4));
        assert_eq!(replayed_old.required_qty.value, Decimal::from(4));
    }

    #[tokio::test]
    async fn actor_matches_stage_roles_supports_operations_and_production_stages() {
        let ops_stage = vec!["operations".to_string()];
        let ops_alias = vec!["ops".to_string()];
        let prod_stage = vec!["production".to_string()];

        assert!(actor_matches_stage_roles(&[Role::Planner], &ops_stage));
        assert!(actor_matches_stage_roles(&[Role::ShopFloorOperator], &ops_stage));
        assert!(actor_matches_stage_roles(&[Role::WarehouseOperator], &ops_stage));
        assert!(actor_matches_stage_roles(&[Role::Admin], &ops_stage));
        assert!(!actor_matches_stage_roles(&[Role::Engineer], &ops_stage));
        assert!(!actor_matches_stage_roles(&[Role::QualityInspector], &ops_stage));
        assert!(!actor_matches_stage_roles(&[Role::Auditor], &ops_stage));
        assert!(!actor_matches_stage_roles(&[Role::Agent], &ops_stage));

        assert!(actor_matches_stage_roles(&[Role::Planner], &ops_alias));
        assert!(actor_matches_stage_roles(&[Role::WarehouseOperator], &ops_alias));
        assert!(actor_matches_stage_roles(&[Role::Planner], &prod_stage));
        assert!(actor_matches_stage_roles(&[Role::ShopFloorOperator], &prod_stage));
        assert!(!actor_matches_stage_roles(&[Role::Engineer], &prod_stage));

        let (state, app, admin_cookie, eng_cookie, _qa_cookie, planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let wh = state
            .auth
            .register_user("wally@ccb.example", "Wally Warehouse", "WhPass!2026")
            .unwrap();
        state
            .auth
            .grant_membership(
                &wh.user_id,
                "ccb-org",
                vec![Role::WarehouseOperator],
                vec![],
                vec![],
            )
            .unwrap();
        let wh_cookie = format!(
            "{SESSION_COOKIE_NAME}={}",
            state
                .auth
                .authenticate_password("wally@ccb.example", "WhPass!2026")
                .unwrap()
                .raw_token
        );

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Operations Release CCB",
                "lane": "standard",
                "stages": [{
                    "stage_id": "stage-ops",
                    "name": "Operations Readiness",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["operations"],
                    "min_approvals": 2
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-OPS-STAGE-1",
                "part_id": "PUMP-OPS-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Add fixture tooling check",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPS-STAGE-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");

        let (st_eng_deny, eng_deny_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPS-STAGE-1/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-ops",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_eng_deny, StatusCode::FORBIDDEN, "{eng_deny_res}");

        let (st_plan_ok, plan_ok_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPS-STAGE-1/signoff",
            &planner_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-ops",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_plan_ok, StatusCode::OK, "{plan_ok_res}");
        assert_eq!(plan_ok_res["data"]["signoff"]["actor_name"], "Austin Planner");

        let (st_wh_ok, wh_ok_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-OPS-STAGE-1/signoff",
            &wh_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-ops",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_wh_ok, StatusCode::OK, "{wh_ok_res}");
        assert_eq!(wh_ok_res["data"]["signoff"]["actor_name"], "Wally Warehouse");
        assert_eq!(wh_ok_res["data"]["eco"]["status"], "approved");
    }

    #[tokio::test]
    async fn draft_eco_reject_and_request_changes_return_409_until_submitted() {
        let (_state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-DRAFT-REV-1",
                "part_id": "BRKT-DRAFT-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Reinforce mounting flange"
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_rej, rej_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-REV-1/reject",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "reason": "Not ready" })),
        )
        .await;
        assert_eq!(st_rej, StatusCode::CONFLICT, "{rej_res}");
        assert!(
            rej_res["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("submitted for review"),
            "{rej_res}"
        );

        let (st_rc, rc_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-REV-1/request-changes",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "note": "Need tolerance callout" })),
        )
        .await;
        assert_eq!(st_rc, StatusCode::CONFLICT, "{rc_res}");
        assert!(
            rc_res["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("submitted for review"),
            "{rc_res}"
        );

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-REV-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");

        let (st_rc_ok, rc_ok_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-REV-1/request-changes",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "note": "Add chamfer spec" })),
        )
        .await;
        assert_eq!(st_rc_ok, StatusCode::OK, "{rc_ok_res}");
        assert_eq!(rc_ok_res["data"]["eco"]["status"], "changes_requested");

        let (st_rej_ok, rej_ok_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-DRAFT-REV-1/reject",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "reason": "Replaced by alternate bracket" })),
        )
        .await;
        assert_eq!(st_rej_ok, StatusCode::OK, "{rej_ok_res}");
        assert_eq!(rej_ok_res["data"]["eco"]["status"], "rejected");
    }

    #[tokio::test]
    async fn eco_timeline_checklist_and_pdm_checkout_resolve_human_display_names() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        let unknown_uuid = "01944b5e-7777-7000-8000-000000000007";

        let (st_up, up_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-LOCK-NAME.step",
                "mime_type": "application/step",
                "content_base64": "U1RFUF9EQVRB",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-NAME-1",
                "revision": "A"
            })),
        )
        .await;
        assert_eq!(st_up, StatusCode::CREATED, "{up_res}");
        assert!(up_res["data"]["checked_out_by_name"].is_null());
        let file_id = up_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_co, co_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/checkout"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_co, StatusCode::OK, "{co_res}");
        assert_eq!(co_res["data"]["file"]["checked_out_by_name"], "Kelly Engineer");

        let (st_list, list_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/files?company=CCB1",
            &admin_cookie,
            None,
        )
        .await;
        assert_eq!(st_list, StatusCode::OK, "{list_res}");
        let listed_file = list_res["data"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["file_id"] == file_id)
            .expect("listed vault file");
        assert_eq!(listed_file["checked_out_by_name"], "Kelly Engineer");

        let (st_hist, hist_res) = req_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/history?company=CCB1"),
            &admin_cookie,
            None,
        )
        .await;
        assert_eq!(st_hist, StatusCode::OK, "{hist_res}");
        assert_eq!(
            hist_res["data"]["history"][0]["checked_out_by_name"],
            "Kelly Engineer"
        );

        let (st_ci, ci_res) = req_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/ccb-org/files/{file_id}/checkin"),
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_ci, StatusCode::OK, "{ci_res}");
        assert!(ci_res["data"]["file"]["checked_out_by_name"].is_null());

        db.update_file_pdm_fields(
            &file_id,
            &FilePdmFieldsUpdate {
                checked_out_by: Some(Some(unknown_uuid.to_string())),
                ..Default::default()
            },
        )
        .unwrap();
        let (st_list2, list2_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/files?company=CCB1",
            &admin_cookie,
            None,
        )
        .await;
        assert_eq!(st_list2, StatusCode::OK, "{list2_res}");
        let locked_unknown = list2_res["data"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["file_id"] == file_id)
            .expect("vault file with unknown lock holder");
        assert!(locked_unknown["checked_out_by_name"].is_null());

        let (st_eco, eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-NAMES-01",
                "part_id": "VALVE-NAME-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Resolve actor display names"
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED, "{eco_res}");

        let (st_sub, sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-NAMES-01/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK, "{sub_res}");
        let first_chk_id = sub_res["data"]["checklist"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(sub_res["data"]["checklist"][0]["completed_by_name"].is_null());

        let (st_chk, chk_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-NAMES-01/checklist/{first_chk_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": true })),
        )
        .await;
        assert_eq!(st_chk, StatusCode::OK, "{chk_res}");
        assert_eq!(chk_res["data"]["item"]["completed_by_name"], "Kelly Engineer");

        let unknown_chk = EcoChecklistItemRow {
            id: "CHK-UNKNOWN-UUID".to_string(),
            eco_id: "ECO-NAMES-01".to_string(),
            company: co.clone(),
            label: "Legacy imported verification".to_string(),
            required: false,
            completed: true,
            completed_by: Some(unknown_uuid.to_string()),
            completed_at: Some(Utc::now().to_rfc3339()),
            linked_rule_id: None,
        };
        db.upsert_eco_checklist_item(&unknown_chk).unwrap();
        let unknown_ev = EventEnvelope::new(
            co.clone(),
            None,
            unknown_uuid,
            CAD_WRITER_ID,
            "eco",
            "ECO-NAMES-01",
            "eco.note_added",
            json!({ "eco_id": "ECO-NAMES-01" }),
        );
        db.append(&[unknown_ev]).unwrap();

        let (st_det, det_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-NAMES-01/detail?company=CCB1",
            &admin_cookie,
            None,
        )
        .await;
        assert_eq!(st_det, StatusCode::OK, "{det_res}");

        let checklist_rows = det_res["data"]["checklist"].as_array().unwrap();
        let kelly_chk = checklist_rows
            .iter()
            .find(|c| c["id"] == first_chk_id)
            .expect("completed checklist item");
        assert_eq!(kelly_chk["completed_by_name"], "Kelly Engineer");
        let legacy_chk = checklist_rows
            .iter()
            .find(|c| c["id"] == "CHK-UNKNOWN-UUID")
            .expect("legacy checklist item");
        assert!(legacy_chk["completed_by_name"].is_null());

        let audit_rows = det_res["data"]["audit_events"].as_array().unwrap();
        let submitted_ev = audit_rows
            .iter()
            .find(|e| e["event_type"] == "eco.submitted")
            .expect("eco.submitted audit event");
        assert_eq!(submitted_ev["actor_name"], "Alex Admin");
        let unknown_audit = audit_rows
            .iter()
            .find(|e| e["event_type"] == "eco.note_added")
            .expect("unknown actor audit event");
        assert!(unknown_audit["actor_name"].is_null());

        let (st_unchk, unchk_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-NAMES-01/checklist/{first_chk_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": false })),
        )
        .await;
        assert_eq!(st_unchk, StatusCode::OK, "{unchk_res}");
        assert!(unchk_res["data"]["item"]["completed_by_name"].is_null());
    }

    #[tokio::test]
    async fn vault_revision_integrity_blocks_stale_from_rev_and_preserves_unreplaced_files() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        let (st_cad_a, cad_a_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "MANIFOLD-V1_RevA.step",
                "content_base64": "U1RFUC1SRVZBLQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "MANIFOLD-V1"
            })),
        )
        .await;
        assert_eq!(st_cad_a, StatusCode::CREATED, "{cad_a_res}");
        let cad_a_id = cad_a_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_pdf_a, pdf_a_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "MANIFOLD-V1_RevA.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "MANIFOLD-V1"
            })),
        )
        .await;
        assert_eq!(st_pdf_a, StatusCode::CREATED, "{pdf_a_res}");
        let pdf_a_id = pdf_a_res["data"]["file_id"].as_str().unwrap().to_string();

        for fid in [&cad_a_id, &pdf_a_id] {
            for target_state in ["pending_approval", "released"] {
                let (st_tr, tr_res) = req_json(
                    &app,
                    Method::POST,
                    &format!("/api/v2/tenants/ccb-org/files/{fid}/transition"),
                    &eng_cookie,
                    Some(json!({ "company": "CCB1", "to_state": target_state })),
                )
                .await;
                assert_eq!(st_tr, StatusCode::OK, "{tr_res}");
            }
        }

        let (st_eco_blk, eco_blk_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-VAULT-BLOCK",
                "part_id": "MANIFOLD-V1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Rev B port chamfer update"
            })),
        )
        .await;
        assert_eq!(st_eco_blk, StatusCode::CREATED, "{eco_blk_res}");

        let (st_sub_blk, sub_blk_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-VAULT-BLOCK/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1", "workflow_id": "WF-STANDARD-CCB" })),
        )
        .await;
        assert_eq!(st_sub_blk, StatusCode::OK, "{sub_blk_res}");

        let (st_det_blk, det_blk_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-VAULT-BLOCK/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det_blk, StatusCode::OK, "{det_blk_res}");
        let missing: Vec<&str> = det_blk_res["data"]["approval_progress"]["missing_required_artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(missing.contains(&"cad_model"), "{missing:?}");
        assert!(missing.contains(&"drawing_pdf"), "{missing:?}");

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "BOM Only Workflow",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_bom_eco, bom_eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-BOMONLY-1",
                "part_id": "MANIFOLD-V1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "BOM fastener note update",
                "workflow_id": wf_id,
                "bom_changes": [{
                    "action": "add",
                    "part_id": "BOLT-M6",
                    "qty_per": "4"
                }]
            })),
        )
        .await;
        assert_eq!(st_bom_eco, StatusCode::CREATED, "{bom_eco_res}");

        let (st_bsub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-BOMONLY-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_bsub, StatusCode::OK);
        let (st_bsg, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-BOMONLY-1/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_bsg, StatusCode::OK);
        let (st_bimp, bimp_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-BOMONLY-1/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_bimp, StatusCode::OK, "{bimp_res}");
        assert!(
            bimp_res["data"]["obsoleted_file_ids"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{bimp_res}"
        );
        assert_eq!(load_tenant_file_row(&db, &co, &cad_a_id).unwrap().pdm_state, "released");
        assert_eq!(load_tenant_file_row(&db, &co, &pdf_a_id).unwrap().pdm_state, "released");

        let (st_cad_b, cad_b_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "MANIFOLD-V1_RevB.step",
                "content_base64": "U1RFUC1SRVZCLQ==",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "MANIFOLD-V1"
            })),
        )
        .await;
        assert_eq!(st_cad_b, StatusCode::CREATED, "{cad_b_res}");
        let cad_b_id = cad_b_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_cad_eco, cad_eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CADONLY-1",
                "part_id": "MANIFOLD-V1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Replace 3D STEP only",
                "workflow_id": wf_id,
                "after_file_id": cad_b_id
            })),
        )
        .await;
        assert_eq!(st_cad_eco, StatusCode::CREATED, "{cad_eco_res}");
        let (st_csub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADONLY-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_csub, StatusCode::OK);
        let (st_csg, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADONLY-1/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_csg, StatusCode::OK);
        let (st_cimp, cimp_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADONLY-1/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_cimp, StatusCode::OK, "{cimp_res}");
        assert_eq!(load_tenant_file_row(&db, &co, &cad_b_id).unwrap().pdm_state, "released");
        assert_eq!(load_tenant_file_row(&db, &co, &cad_a_id).unwrap().pdm_state, "obsolete");
        assert_eq!(load_tenant_file_row(&db, &co, &pdf_a_id).unwrap().pdm_state, "released");

        let (st_pdf_eco, pdf_eco_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "MANIFOLD-V1_RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "linked_entity_kind": "eco",
                "linked_entity_id": "ECO-VAULT-BLOCK"
            })),
        )
        .await;
        assert_eq!(st_pdf_eco, StatusCode::CREATED, "{pdf_eco_res}");

        let (st_det_ok, det_ok_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-VAULT-BLOCK/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det_ok, StatusCode::OK, "{det_ok_res}");
        assert_eq!(
            det_ok_res["data"]["approval_progress"]["missing_required_artifacts"],
            json!([])
        );
    }

    #[tokio::test]
    async fn second_eco_uses_single_active_bom_without_doubling_lines_or_costs() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");
        let plant = resolve_default_plant(&db, &co, None).unwrap();
        let today = Utc::now().date_naive();

        db.with_writer_tx(|tx| {
            let make_item = |id: &str, kind: ItemKind, cost: i64| ItemRecord {
                id: PartId::new(id),
                company: co.clone(),
                sku: id.to_string(),
                name: id.to_string(),
                description: id.to_string(),
                kind,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(cost),
                default_sell_price: Decimal::ZERO,
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            };
            let _ = MasterStore::create(tx, &make_item("PUMP-CHAIN", ItemKind::Manufactured, 0))?;
            let _ = MasterStore::create(tx, &make_item("COMP-SEAL", ItemKind::Purchased, 10))?;
            let _ = MasterStore::create(tx, &make_item("COMP-HOUSING", ItemKind::Purchased, 25))?;
            let _ = MasterStore::create(tx, &make_item("COMP-SHIM", ItemKind::Purchased, 15))?;
            let _ = MasterStore::create(tx, &make_item("COMP-SEAL-PRO", ItemKind::Purchased, 20))?;

            let mk_line = |comp: &str| BomLineRecord {
                component_item_id: PartId::new(comp),
                qty_per: Decimal::ONE,
                unit: Unit::Ea,
                component_scrap_pct: Decimal::ZERO,
                is_phantom: false,
                operation_seq: None,
                is_optional: false,
                effective_from: None,
                effective_to: None,
                alt_group: None,
                usage_probability_pct: None,
                is_co_product: false,
                is_by_product: false,
            };
            let bom_a = BomRecord {
                id: "BOM-PUMP-CHAIN-A".to_string(),
                company: co.clone(),
                plant_id: plant.clone(),
                parent_item_id: PartId::new("PUMP-CHAIN"),
                revision: Revision::new("A"),
                alt_bom: "01".to_string(),
                valid_from: Some(today - Duration::days(30)),
                valid_to: None,
                base_qty: Decimal::ONE,
                lines: vec![mk_line("COMP-SEAL"), mk_line("COMP-HOUSING")],
            };
            let _ = MasterStore::create(tx, &bom_a)?;
            Ok(())
        })
        .unwrap();

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Chain BOM Workflow",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_e1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CHAIN-1",
                "part_id": "PUMP-CHAIN",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Add alignment shim",
                "workflow_id": wf_id,
                "bom_changes": [{
                    "action": "add",
                    "part_id": "COMP-SHIM",
                    "qty_per": "1"
                }]
            })),
        )
        .await;
        assert_eq!(st_e1, StatusCode::CREATED);
        let (st_s1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_s1, StatusCode::OK);
        let (st_sg1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-1/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_sg1, StatusCode::OK);
        let (st_i1, i1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-1/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_i1, StatusCode::OK, "{i1_res}");
        assert_eq!(i1_res["data"]["bom_lines_before"], 2);
        assert_eq!(i1_res["data"]["bom_lines_after"], 3);

        let (st_e2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CHAIN-2",
                "part_id": "PUMP-CHAIN",
                "from_rev": "B",
                "to_rev": "C",
                "title": "Upgrade shaft seal",
                "workflow_id": wf_id,
                "bom_changes": [{
                    "action": "replace_part",
                    "part_id": "COMP-SEAL",
                    "replacement_part_id": "COMP-SEAL-PRO",
                    "qty_per": "1"
                }]
            })),
        )
        .await;
        assert_eq!(st_e2, StatusCode::CREATED);

        let (st_det2, det2_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-2/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det2, StatusCode::OK, "{det2_res}");
        assert_eq!(
            det2_res["data"]["current_bom_lines"].as_array().unwrap().len(),
            3
        );
        assert_eq!(det2_res["data"]["before_bom"].as_array().unwrap().len(), 3);
        assert_eq!(det2_res["data"]["after_bom"].as_array().unwrap().len(), 3);

        let (st_s2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-2/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_s2, StatusCode::OK);
        let (st_sg2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-2/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_sg2, StatusCode::OK);
        let (st_i2, i2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHAIN-2/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_i2, StatusCode::OK, "{i2_res}");
        assert_eq!(i2_res["data"]["bom_lines_before"], 3);
        assert_eq!(i2_res["data"]["bom_lines_after"], 3);
        assert_eq!(
            i2_res["data"]["created_bom_ids"].as_array().unwrap().len(),
            1
        );
        let unit_delta: Decimal = i2_res["data"]["blast_radius"]["financial_impact"]
            ["unit_cost_delta"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(unit_delta, Decimal::from(10));
    }

    #[tokio::test]
    async fn cross_dept_ccb_comments_checklist_lock_and_parallel_sla_stages() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;

        let make_user_cookie = |email: &str, name: &str, role: Role| -> (String, String) {
            let user = state
                .auth
                .register_user(email, name, "RolePass!2026")
                .unwrap();
            state
                .auth
                .grant_membership(&user.user_id, "ccb-org", vec![role], vec![], vec![])
                .unwrap();
            let sess = state
                .auth
                .authenticate_password(email, "RolePass!2026")
                .unwrap();
            (
                user.user_id,
                format!("{SESSION_COOKIE_NAME}={}", sess.raw_token),
            )
        };
        let (shop_uid, shop_cookie) =
            make_user_cookie("shop@ccb.example", "Shane Operator", Role::ShopFloorOperator);
        let (_, sales_cookie) =
            make_user_cookie("sales@ccb.example", "Sam Sales", Role::SalesRep);
        let (_, acct_cookie) =
            make_user_cookie("acct@ccb.example", "Alice Finance", Role::Accountant);
        let (_, wh_cookie) =
            make_user_cookie("wh@ccb.example", "Walter Warehouse", Role::WarehouseOperator);
        let (_, auditor_cookie) =
            make_user_cookie("audit@ccb.example", "Audrey Auditor", Role::Auditor);
        let agent_tok = state
            .auth
            .mint_agent_token(&shop_uid, "ccb-org", "Comment Bot", vec![], vec![], None)
            .unwrap();

        let (st_eco, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-PARALLEL-1",
                "part_id": "GEAR-900",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Adjust spline undercut"
            })),
        )
        .await;
        assert_eq!(st_eco, StatusCode::CREATED);

        let (st_sub, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1", "workflow_id": "WF-STANDARD-CCB" })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::OK);

        let (st_det, det_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det, StatusCode::OK, "{det_res}");
        assert_eq!(
            det_res["data"]["sla"]["active_stage_name"],
            "Engineering Review, Quality Review"
        );
        assert_eq!(
            det_res["data"]["sla"]["active_stage_names"],
            json!(["Engineering Review", "Quality Review"])
        );
        assert_eq!(
            det_res["data"]["sla"]["active_stage_ids"],
            json!(["stage-eng-review", "stage-qa-review"])
        );
        assert_eq!(
            det_res["data"]["eco"]["active_stage_name"],
            "Engineering Review, Quality Review"
        );
        assert_eq!(
            det_res["data"]["eco"]["active_stage_names"],
            json!(["Engineering Review", "Quality Review"])
        );

        let (st_eng_sg, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/signoff",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "stage_id": "stage-eng-review",
                "decision": "approved"
            })),
        )
        .await;
        assert_eq!(st_eng_sg, StatusCode::OK);

        let (st_det_after, det_after_res) = req_json(
            &app,
            Method::GET,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/detail?company=CCB1",
            &eng_cookie,
            None,
        )
        .await;
        assert_eq!(st_det_after, StatusCode::OK, "{det_after_res}");
        assert_eq!(
            det_after_res["data"]["sla"]["active_stage_name"],
            "Quality Review"
        );
        assert_eq!(
            det_after_res["data"]["sla"]["active_stage_names"],
            json!(["Quality Review"])
        );

        for (label, cookie) in [
            ("shop_floor", &shop_cookie),
            ("sales", &sales_cookie),
            ("accountant", &acct_cookie),
            ("warehouse", &wh_cookie),
        ] {
            let (st_cmt, cmt_res) = req_json(
                &app,
                Method::POST,
                "/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/comments",
                cookie,
                Some(json!({
                    "company": "CCB1",
                    "body": format!("Cross-department note from {label}")
                })),
            )
            .await;
            assert_eq!(st_cmt, StatusCode::CREATED, "{label} failed: {cmt_res}");
        }

        let aud_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/comments")
                    .header(header::COOKIE, &auditor_cookie)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(aud_resp.status(), StatusCode::FORBIDDEN);

        let ag_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/tenants/ccb-org/ecm/ecos/ECO-PARALLEL-1/comments")
                    .header(header::AUTHORIZATION, format!("Bearer {}", agent_tok.raw_token))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ag_resp.status(), StatusCode::FORBIDDEN);

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "Checklist Lock Workflow",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [{
                    "label": "Verify tolerance stack",
                    "required": true
                }],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_l1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CHKLOCK-1",
                "part_id": "GEAR-901",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Lock checklist after approval",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_l1, StatusCode::CREATED);

        let (st_l1_sub, l1_sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_l1_sub, StatusCode::OK, "{l1_sub_res}");
        let chk_id = l1_sub_res["data"]["checklist"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_chk_ok, _) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-1/checklist/{chk_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": true })),
        )
        .await;
        assert_eq!(st_chk_ok, StatusCode::OK);

        let (st_l1_sg, l1_sg_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-1/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_l1_sg, StatusCode::OK, "{l1_sg_res}");
        assert_eq!(l1_sg_res["data"]["eco"]["status"], "approved");

        let (st_locked_app, locked_app_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-1/checklist/{chk_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": false })),
        )
        .await;
        assert_eq!(st_locked_app, StatusCode::CONFLICT, "{locked_app_res}");

        let (st_l1_imp, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-1/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_l1_imp, StatusCode::OK);

        let (st_locked_imp, locked_imp_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-1/checklist/{chk_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": false })),
        )
        .await;
        assert_eq!(st_locked_imp, StatusCode::CONFLICT, "{locked_imp_res}");

        let (st_l2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CHKLOCK-REJ",
                "part_id": "GEAR-902",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Lock checklist after rejection",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_l2, StatusCode::CREATED);

        let (st_l2_sub, l2_sub_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-REJ/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_l2_sub, StatusCode::OK, "{l2_sub_res}");
        let rej_chk_id = l2_sub_res["data"]["checklist"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_rej, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-REJ/reject",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "reason": "Withdrawn" })),
        )
        .await;
        assert_eq!(st_rej, StatusCode::OK);

        let (st_locked_rej, locked_rej_res) = req_json(
            &app,
            Method::PATCH,
            &format!("/api/v2/tenants/ccb-org/ecm/ecos/ECO-CHKLOCK-REJ/checklist/{rej_chk_id}"),
            &eng_cookie,
            Some(json!({ "company": "CCB1", "completed": true })),
        )
        .await;
        assert_eq!(st_locked_rej, StatusCode::CONFLICT, "{locked_rej_res}");
    }

    #[tokio::test]
    async fn eco_after_file_id_rejects_pdf_before_file_obsolete_and_released_from_rev() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        let (st_cad_a, cad_a_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-GUARD_RevA.step",
                "content_base64": "U1RFUC1SRVZBLQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-GUARD"
            })),
        )
        .await;
        assert_eq!(st_cad_a, StatusCode::CREATED, "{cad_a_res}");
        let cad_a_id = cad_a_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_obs, obs_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-GUARD_Obs.step",
                "content_base64": "U1RFUC1PQlMt",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-GUARD"
            })),
        )
        .await;
        assert_eq!(st_obs, StatusCode::CREATED, "{obs_res}");
        let obs_id = obs_res["data"]["file_id"].as_str().unwrap().to_string();

        for target_state in ["pending_approval", "released"] {
            let (st, res) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/ccb-org/files/{cad_a_id}/transition"),
                &eng_cookie,
                Some(json!({ "company": "CCB1", "to_state": target_state })),
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{res}");
        }
        for target_state in ["pending_approval", "released", "obsolete"] {
            let (st, res) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/ccb-org/files/{obs_id}/transition"),
                &eng_cookie,
                Some(json!({ "company": "CCB1", "to_state": target_state })),
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{res}");
        }

        let (st_pdf_b, pdf_b_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-GUARD_RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-GUARD"
            })),
        )
        .await;
        assert_eq!(st_pdf_b, StatusCode::CREATED, "{pdf_b_res}");
        let pdf_b_id = pdf_b_res["data"]["file_id"].as_str().unwrap().to_string();

        let (st_cad_b, cad_b_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-GUARD_RevB.step",
                "content_base64": "U1RFUC1SRVZCLQ==",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-GUARD"
            })),
        )
        .await;
        assert_eq!(st_cad_b, StatusCode::CREATED, "{cad_b_res}");
        let cad_b_id = cad_b_res["data"]["file_id"].as_str().unwrap().to_string();

        for (label, payload) in [
            (
                "same_before_and_after",
                json!({
                    "company": "CCB1",
                    "part_id": "VALVE-GUARD",
                    "from_rev": "A",
                    "to_rev": "B",
                    "title": "Duplicate before/after",
                    "before_file_id": "FILE-SAME-1",
                    "after_file_id": "FILE-SAME-1"
                }),
            ),
            (
                "drawing_pdf_as_after",
                json!({
                    "company": "CCB1",
                    "part_id": "VALVE-GUARD",
                    "from_rev": "A",
                    "to_rev": "B",
                    "title": "PDF as after_file_id",
                    "after_file_id": pdf_b_id
                }),
            ),
            (
                "released_from_rev_as_after",
                json!({
                    "company": "CCB1",
                    "part_id": "VALVE-GUARD",
                    "from_rev": "A",
                    "to_rev": "B",
                    "title": "Released Rev A as after_file_id",
                    "after_file_id": cad_a_id
                }),
            ),
            (
                "obsolete_as_after",
                json!({
                    "company": "CCB1",
                    "part_id": "VALVE-GUARD",
                    "from_rev": "A",
                    "to_rev": "B",
                    "title": "Obsolete file as after_file_id",
                    "after_file_id": obs_id
                }),
            ),
        ] {
            let (st, res) = req_json(
                &app,
                Method::POST,
                "/api/v2/tenants/ccb-org/ecm/ecos",
                &admin_cookie,
                Some(payload),
            )
            .await;
            assert_eq!(
                st,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{label} should return 422: {res}"
            );
        }

        let (st_draft, draft_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-GUARD-PATCH",
                "part_id": "VALVE-GUARD",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Guard patch validation",
                "before_file_id": cad_a_id
            })),
        )
        .await;
        assert_eq!(st_draft, StatusCode::CREATED, "{draft_res}");

        for (label, patch_body) in [
            ("patch_pdf", json!({ "company": "CCB1", "after_file_id": pdf_b_id })),
            (
                "patch_same_as_before",
                json!({ "company": "CCB1", "after_file_id": cad_a_id }),
            ),
            (
                "patch_released_from_rev_without_before",
                json!({ "company": "CCB1", "before_file_id": "", "after_file_id": cad_a_id }),
            ),
            ("patch_obsolete", json!({ "company": "CCB1", "after_file_id": obs_id })),
        ] {
            let (st, res) = req_json(
                &app,
                Method::PATCH,
                "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GUARD-PATCH",
                &admin_cookie,
                Some(patch_body),
            )
            .await;
            assert_eq!(
                st,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{label} should return 422: {res}"
            );
        }

        let (st_ok, ok_res) = req_json(
            &app,
            Method::PATCH,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GUARD-PATCH",
            &admin_cookie,
            Some(json!({ "company": "CCB1", "after_file_id": cad_b_id })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{ok_res}");

        let (st_leg_a, leg_a_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "VALVE-FORCE_RevA.step",
                "content_base64": "U1RFUC1GT1JDRV9SRVZBLQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "VALVE-FORCE"
            })),
        )
        .await;
        assert_eq!(st_leg_a, StatusCode::CREATED, "{leg_a_res}");
        let cad_force_a_id = leg_a_res["data"]["file_id"].as_str().unwrap().to_string();
        for target_state in ["pending_approval", "released"] {
            let (st, res) = req_json(
                &app,
                Method::POST,
                &format!("/api/v2/tenants/ccb-org/files/{cad_force_a_id}/transition"),
                &eng_cookie,
                Some(json!({ "company": "CCB1", "to_state": target_state })),
            )
            .await;
            assert_eq!(st, StatusCode::OK, "{res}");
        }

        let row_force_a = load_tenant_file_row(&db, &co, &cad_force_a_id).unwrap();
        let row_obs = load_tenant_file_row(&db, &co, &obs_id).unwrap();
        let row_b = load_tenant_file_row(&db, &co, &cad_b_id).unwrap();

        let forced_eco = EcoRecord {
            eco_id: "ECO-GUARD-FORCE".to_string(),
            company: co.clone(),
            part_id: PartId::new("VALVE-FORCE"),
            from_rev: Revision::new("A"),
            to_rev: Revision::new("B"),
            title: "Pre-existing row pointing to released from_rev".to_string(),
            reason: None,
            status: "approved".to_string(),
            process_kind: Some("subtractive_cnc".to_string()),
            before_file_id: None,
            after_file_id: Some(cad_force_a_id.clone()),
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
            priority: None,
            assignee: None,
            due_date: None,
            external_issue_key: None,
            drafted_by: None,
            rejected_reason: None,
            changes_requested_note: None,
            created_at: Some(Utc::now().to_rfc3339()),
        };
        assert!(!file_belongs_to_eco_target_revision(
            &row_force_a,
            &forced_eco
        ));

        let mut forced_obs = forced_eco.clone();
        forced_obs.part_id = PartId::new("VALVE-GUARD");
        forced_obs.after_file_id = Some(obs_id.clone());
        assert!(!file_belongs_to_eco_target_revision(&row_obs, &forced_obs));

        let mut forced_same = forced_eco.clone();
        forced_same.part_id = PartId::new("VALVE-GUARD");
        forced_same.before_file_id = Some(cad_b_id.clone());
        forced_same.after_file_id = Some(cad_b_id.clone());
        assert!(!file_belongs_to_eco_target_revision(&row_b, &forced_same));

        db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &forced_eco))
            .unwrap();
        let (st_imp, imp_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-GUARD-FORCE/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_imp, StatusCode::OK, "{imp_res}");
        assert!(
            !imp_res["data"]["released_file_ids"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(cad_force_a_id.as_str())),
            "released from_rev file should stay untouched: {imp_res}"
        );
        let row_a_after = load_tenant_file_row(&db, &co, &cad_force_a_id).unwrap();
        assert_eq!(row_a_after.pdm_state, "released");
        assert_eq!(row_a_after.revision.as_deref(), Some("A"));
    }

    #[tokio::test]
    async fn eco_implement_updates_item_cad_file_and_digest_from_after_file_or_attached_cad() {
        let (state, app, admin_cookie, eng_cookie, _qa_cookie, _planner_cookie) =
            setup_multi_user_eco_workspace().await;
        let db = state.open_tenant_for_master("ccb-org").unwrap();
        let co = CompanyCode::new("CCB1");

        let (st_wf, wf_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/workflows",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "name": "CAD Cutover Workflow",
                "lane": "standard_ccb",
                "stages": [{
                    "stage_id": "stage-eng",
                    "name": "Engineering",
                    "order": 1,
                    "mode": "sequential",
                    "roles": ["engineer", "admin"],
                    "min_approvals": 1
                }],
                "required_checklist": [],
                "required_artifacts": []
            })),
        )
        .await;
        assert_eq!(st_wf, StatusCode::CREATED, "{wf_res}");
        let wf_id = wf_res["data"]["workflow"]["workflow_id"]
            .as_str()
            .unwrap()
            .to_string();

        let (st_a1, a1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING-CAD-1_RevA.step",
                "content_base64": "U1RFUC1IMV9SRVZBLQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-CAD-1"
            })),
        )
        .await;
        assert_eq!(st_a1, StatusCode::CREATED, "{a1_res}");
        let cad1_a_id = a1_res["data"]["file_id"].as_str().unwrap().to_string();
        let cad1_a_sha = a1_res["data"]["sha256"].as_str().unwrap().to_string();

        let (st_a2, a2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING-CAD-2_RevA.step",
                "content_base64": "U1RFUC1IMl9SRVZBLQ==",
                "revision": "A",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-CAD-2"
            })),
        )
        .await;
        assert_eq!(st_a2, StatusCode::CREATED, "{a2_res}");
        let cad2_a_id = a2_res["data"]["file_id"].as_str().unwrap().to_string();
        let cad2_a_sha = a2_res["data"]["sha256"].as_str().unwrap().to_string();

        for fid in [&cad1_a_id, &cad2_a_id] {
            for target_state in ["pending_approval", "released"] {
                let (st, res) = req_json(
                    &app,
                    Method::POST,
                    &format!("/api/v2/tenants/ccb-org/files/{fid}/transition"),
                    &eng_cookie,
                    Some(json!({ "company": "CCB1", "to_state": target_state })),
                )
                .await;
                assert_eq!(st, StatusCode::OK, "{res}");
            }
        }

        db.with_writer_tx(|tx| {
            let mk_item = |id: &str, fid: &str, sha: &str| ItemRecord {
                id: PartId::new(id),
                company: co.clone(),
                sku: id.to_string(),
                name: id.to_string(),
                description: id.to_string(),
                kind: ItemKind::Manufactured,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::from(50),
                default_sell_price: Decimal::from(100),
                revenue_account: None,
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: Some(fid.to_string()),
                cad_digest: Some(sha.to_string()),
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: Some(Revision::new("A")),
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            };
            let _ = MasterStore::create(tx, &mk_item("HOUSING-CAD-1", &cad1_a_id, &cad1_a_sha))?;
            let _ = MasterStore::create(tx, &mk_item("HOUSING-CAD-2", &cad2_a_id, &cad2_a_sha))?;
            Ok(())
        })
        .unwrap();

        let (st_b1, b1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING-CAD-1_RevB.step",
                "content_base64": "U1RFUC1IMV9SRVZC",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-CAD-1"
            })),
        )
        .await;
        assert_eq!(st_b1, StatusCode::CREATED, "{b1_res}");
        let cad1_b_id = b1_res["data"]["file_id"].as_str().unwrap().to_string();
        let cad1_b_sha = b1_res["data"]["sha256"].as_str().unwrap().to_string();

        let (st_e1, e1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CADPTR-1",
                "part_id": "HOUSING-CAD-1",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Cut over housing 1 CAD pointer",
                "workflow_id": wf_id,
                "before_file_id": cad1_a_id,
                "after_file_id": cad1_b_id
            })),
        )
        .await;
        assert_eq!(st_e1, StatusCode::CREATED, "{e1_res}");

        let (st_s1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADPTR-1/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_s1, StatusCode::OK);
        let (st_sg1, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADPTR-1/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_sg1, StatusCode::OK);
        let (st_i1, i1_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADPTR-1/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_i1, StatusCode::OK, "{i1_res}");

        let item1 = db
            .with_reader(|c| MasterStore::get::<ItemRecord>(c, "HOUSING-CAD-1"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(item1.revision.as_ref().map(Revision::as_str), Some("B"));
        assert_eq!(item1.cad_file.as_deref(), Some(cad1_b_id.as_str()));
        assert_eq!(item1.cad_digest.as_deref(), Some(cad1_b_sha.as_str()));

        let (st_e2, e2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos",
            &admin_cookie,
            Some(json!({
                "company": "CCB1",
                "eco_id": "ECO-CADPTR-2",
                "part_id": "HOUSING-CAD-2",
                "from_rev": "A",
                "to_rev": "B",
                "title": "Cut over housing 2 CAD pointer via ECO-attached CAD",
                "workflow_id": wf_id
            })),
        )
        .await;
        assert_eq!(st_e2, StatusCode::CREATED, "{e2_res}");

        let (st_pdf2, pdf2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING-CAD-2_RevB.pdf",
                "mime_type": "application/pdf",
                "content_base64": "JVBERi0xLjQK",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-CAD-2",
                "eco_id": "ECO-CADPTR-2"
            })),
        )
        .await;
        assert_eq!(st_pdf2, StatusCode::CREATED, "{pdf2_res}");

        let (st_b2, b2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/files",
            &eng_cookie,
            Some(json!({
                "company": "CCB1",
                "filename": "HOUSING-CAD-2_RevB.step",
                "content_base64": "U1RFUC1IMl9SRVZC",
                "revision": "B",
                "linked_entity_kind": "item",
                "linked_entity_id": "HOUSING-CAD-2",
                "eco_id": "ECO-CADPTR-2"
            })),
        )
        .await;
        assert_eq!(st_b2, StatusCode::CREATED, "{b2_res}");
        let cad2_b_id = b2_res["data"]["file_id"].as_str().unwrap().to_string();
        let cad2_b_sha = b2_res["data"]["sha256"].as_str().unwrap().to_string();

        let (st_s2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADPTR-2/submit",
            &admin_cookie,
            Some(json!({ "company": "CCB1" })),
        )
        .await;
        assert_eq!(st_s2, StatusCode::OK);
        let (st_sg2, _) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADPTR-2/signoff",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "stage_id": "stage-eng", "decision": "approved" })),
        )
        .await;
        assert_eq!(st_sg2, StatusCode::OK);
        let (st_i2, i2_res) = req_json(
            &app,
            Method::POST,
            "/api/v2/tenants/ccb-org/ecm/ecos/ECO-CADPTR-2/implement",
            &eng_cookie,
            Some(json!({ "company": "CCB1", "bump_item_rev": true })),
        )
        .await;
        assert_eq!(st_i2, StatusCode::OK, "{i2_res}");

        let item2 = db
            .with_reader(|c| MasterStore::get::<ItemRecord>(c, "HOUSING-CAD-2"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(item2.revision.as_ref().map(Revision::as_str), Some("B"));
        assert_eq!(item2.cad_file.as_deref(), Some(cad2_b_id.as_str()));
        assert_eq!(item2.cad_digest.as_deref(), Some(cad2_b_sha.as_str()));
    }
}
