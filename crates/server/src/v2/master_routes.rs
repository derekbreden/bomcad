//! Transactional 21-entity Master Data CRUD, editable industry Chart of Accounts CRUD,
//! and atomic auto-numbering sequence routes under `/api/v2/tenants/{tenant}/master/*`.
//!
//! Security & concurrency guarantees:
//! - Fail-closed authentication (`Cookie` / `Authorization: Bearer`) and per-tenant membership.
//! - Hard RBAC invariant: `Role::Agent` may `GET` (`ReadAll`), and is strictly rejected with
//!   `HTTP 403 FORBIDDEN` on every `POST`, `PUT`, and `DELETE`.
//! - Compare-and-swap optimistic concurrency control (`expected_version` -> `409 CONFLICT` on stale).
//! - Emits a per-tenant SSE notification on every committed master write.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::str::FromStr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, header};
use bomcad_auth::AuthenticatedPrincipal;
use bomcad_erp_core::{Authorizer, CompanyCode, PartId, Permission};
use bomcad_master::{
    BankConnectionRecord, BomRecord, BusinessProfile, CompanyRecord, CustomerRecord, EntityKind,
    FixedAssetRecord, ItemRecord, ListPage, ListQuery, LoanRecord, MasterEntity, MasterStore,
    PlannedOrderRecord, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus,
    PurchaseRequisitionRecord, QuoteEstimateRecord, RecurringScheduleRecord, RoutingRecord,
    SalesOrderRecord, SalesOrderStatus, ServiceItemRecord, StoredEntity, TaxProfileRecord,
    UpsertAccountInput, VendorRecord, WarehouseBinRecord, WorkCenterRecord, WorkOrderRecord,
    WorkOrderStatus,
};
use bomcad_ops::{
    OpsEngine, WorkOrder as OpsWorkOrder, WorkOrderId, WorkOrderStatus as OpsWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

/// Maps all 21 canonical REST URL path slugs to [`bomcad_master::EntityKind`].
pub fn parse_entity_slug(slug: &str) -> Option<EntityKind> {
    match slug.trim().to_ascii_lowercase().as_str() {
        "companies" => Some(EntityKind::Company),
        "plants" => Some(EntityKind::Plant),
        "bins" => Some(EntityKind::WarehouseBin),
        "customers" => Some(EntityKind::Customer),
        "vendors" => Some(EntityKind::Vendor),
        "items" => Some(EntityKind::Item),
        "service-items" => Some(EntityKind::ServiceItem),
        "boms" => Some(EntityKind::Bom),
        "routings" => Some(EntityKind::Routing),
        "work-centers" => Some(EntityKind::WorkCenter),
        "sales-orders" => Some(EntityKind::SalesOrder),
        "quotes" => Some(EntityKind::QuoteEstimate),
        "work-orders" => Some(EntityKind::WorkOrder),
        "purchase-orders" => Some(EntityKind::PurchaseOrder),
        "requisitions" => Some(EntityKind::PurchaseRequisition),
        "planned-orders" => Some(EntityKind::PlannedOrder),
        "fixed-assets" => Some(EntityKind::FixedAsset),
        "loans" => Some(EntityKind::Loan),
        "tax-profiles" => Some(EntityKind::TaxProfile),
        "recurring-schedules" => Some(EntityKind::RecurringSchedule),
        "bank-connections" => Some(EntityKind::BankConnection),
        _ => None,
    }
}

macro_rules! dispatch_master_entity {
    ($kind:expr, $func:ident, $($arg:expr),+ $(,)?) => {
        match $kind {
            EntityKind::Company => $func::<CompanyRecord>($($arg),+),
            EntityKind::Plant => $func::<PlantRecord>($($arg),+),
            EntityKind::WarehouseBin => $func::<WarehouseBinRecord>($($arg),+),
            EntityKind::Customer => $func::<CustomerRecord>($($arg),+),
            EntityKind::Vendor => $func::<VendorRecord>($($arg),+),
            EntityKind::Item => $func::<ItemRecord>($($arg),+),
            EntityKind::ServiceItem => $func::<ServiceItemRecord>($($arg),+),
            EntityKind::Bom => $func::<BomRecord>($($arg),+),
            EntityKind::Routing => $func::<RoutingRecord>($($arg),+),
            EntityKind::WorkCenter => $func::<WorkCenterRecord>($($arg),+),
            EntityKind::SalesOrder => $func::<SalesOrderRecord>($($arg),+),
            EntityKind::QuoteEstimate => $func::<QuoteEstimateRecord>($($arg),+),
            EntityKind::WorkOrder => $func::<WorkOrderRecord>($($arg),+),
            EntityKind::PurchaseOrder => $func::<PurchaseOrderRecord>($($arg),+),
            EntityKind::PurchaseRequisition => $func::<PurchaseRequisitionRecord>($($arg),+),
            EntityKind::PlannedOrder => $func::<PlannedOrderRecord>($($arg),+),
            EntityKind::FixedAsset => $func::<FixedAssetRecord>($($arg),+),
            EntityKind::Loan => $func::<LoanRecord>($($arg),+),
            EntityKind::TaxProfile => $func::<TaxProfileRecord>($($arg),+),
            EntityKind::RecurringSchedule => $func::<RecurringScheduleRecord>($($arg),+),
            EntityKind::BankConnection => $func::<BankConnectionRecord>($($arg),+),
        }
    };
}

#[derive(Debug, Default, Deserialize)]
pub struct MasterListParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct VersionQuery {
    #[serde(default)]
    pub expected_version: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct VersionBody {
    #[serde(default)]
    expected_version: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountsListParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct AccountCompanyParam {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ItemWhereUsedQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApplyTemplateRequest {
    company: String,
    #[serde(alias = "template")]
    business_profile: BusinessProfile,
}

#[derive(Debug, Deserialize)]
struct NextSequenceRequest {
    company: String,
    prefix: String,
    #[serde(default)]
    year: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MasterWriteAction {
    Create,
    Update,
    Archive,
    Restore,
}

const FINANCE_MASTER_PERMS: &[Permission] = &[
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
    Permission::ManageMasterData,
];

fn permissions_for_master_kind(
    kind: EntityKind,
    action: MasterWriteAction,
) -> &'static [Permission] {
    match kind {
        // Engineering master: Parts/Items, BOMs, Routings.
        // Planners (`EditPlanningParams`) may also update MM02 MRP 1–4 fields on Items.
        EntityKind::Item => match action {
            MasterWriteAction::Update => &[
                Permission::EditEngineeringMaster,
                Permission::EditPlanningParams,
                Permission::ManageMasterData,
            ],
            MasterWriteAction::Create
            | MasterWriteAction::Archive
            | MasterWriteAction::Restore => &[
                Permission::EditEngineeringMaster,
                Permission::ManageMasterData,
            ],
        },
        EntityKind::Bom | EntityKind::Routing => &[
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        // Planning & production master
        EntityKind::WorkCenter => &[
            Permission::EditPlanningParams,
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        EntityKind::PurchaseRequisition => &[
            Permission::EditPlanningParams,
            Permission::ManageProcurementMaster,
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        EntityKind::WorkOrder => &[
            Permission::EditPlanningParams,
            Permission::ReleaseProduction,
            Permission::ManageMasterData,
        ],
        EntityKind::PlannedOrder => &[
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
        // Warehouse master
        EntityKind::WarehouseBin => &[
            Permission::PostStock,
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
        // Procurement master
        EntityKind::Vendor => &[
            Permission::ManageProcurementMaster,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        EntityKind::PurchaseOrder => match action {
            MasterWriteAction::Create | MasterWriteAction::Update => &[
                Permission::ManageProcurementMaster,
                Permission::ApprovePo,
                Permission::EditPlanningParams,
                Permission::ManageMasterData,
            ],
            MasterWriteAction::Archive | MasterWriteAction::Restore => &[
                Permission::ManageProcurementMaster,
                Permission::ApprovePo,
                Permission::ManageMasterData,
            ],
        },
        // Sales & commercial master
        EntityKind::Customer | EntityKind::QuoteEstimate | EntityKind::SalesOrder => &[
            Permission::WriteSales,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        EntityKind::ServiceItem => &[
            Permission::EditEngineeringMaster,
            Permission::WriteSales,
            Permission::ManageProcurementMaster,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        // Finance & organizational master
        EntityKind::Company
        | EntityKind::Plant
        | EntityKind::FixedAsset
        | EntityKind::Loan
        | EntityKind::TaxProfile
        | EntityKind::RecurringSchedule
        | EntityKind::BankConnection => FINANCE_MASTER_PERMS,
    }
}

fn permissions_for_sequence_prefix(prefix: &str) -> &'static [Permission] {
    match prefix.trim().to_ascii_uppercase().as_str() {
        // Sales & commercial document numbers
        "SO" | "QT" | "QTE" | "QUOTE" | "EST" | "CUST" | "CUS" | "INV" | "CR" | "CN" | "RMA" => &[
            Permission::WriteSales,
            Permission::PostInvoice,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        // Procurement document numbers
        "PO" | "PR" | "REQ" | "VEND" | "VEN" | "RFQ" => &[
            Permission::ManageProcurementMaster,
            Permission::ApprovePo,
            Permission::EditPlanningParams,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        // Engineering & PLM document numbers
        "ITEM" | "PART" | "PN" | "SKU" | "BOM" | "RTG" | "ROUT" | "ECO" | "ECN" | "DWG" => &[
            Permission::EditEngineeringMaster,
            Permission::ApproveEco,
            Permission::ManageMasterData,
        ],
        // Planning & production document numbers
        "WO" | "PLO" | "PO-PLAN" | "WC" | "MO" | "JOB" => &[
            Permission::EditPlanningParams,
            Permission::ReleaseProduction,
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        // Warehouse & inventory document numbers
        "GR" | "GI" | "SHP" | "SHIP" | "DEL" | "BIN" | "LOT" | "SER" | "PICK" | "WAVE" | "REM" => &[
            Permission::PostStock,
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
        // Quality management document numbers
        "NCR" | "CAPA" | "INSP" | "FAI" | "COC" | "GAUGE" | "CAL" | "QPLAN" => &[
            Permission::ManageQuality,
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        // Finance & accounting document numbers
        "JE" | "JRN" | "BILL" | "CHK" | "PAY" | "PMT" | "FA" | "ASSET" | "LOAN" | "TAX" => {
            FINANCE_MASTER_PERMS
        }
        // Custom prefixes require any human domain master write permission (never Agent/Auditor)
        _ => &[
            Permission::ManageMasterData,
            Permission::ManageFinanceMaster,
            Permission::EditEngineeringMaster,
            Permission::EditPlanningParams,
            Permission::ManageProcurementMaster,
            Permission::WriteSales,
            Permission::ManageQuality,
        ],
    }
}

fn require_human_with_any_permission(
    principal: &AuthenticatedPrincipal,
    perms: &[Permission],
) -> Result<(), ApiV2Err> {
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }
    if perms.iter().any(|p| principal.actor.has_permission(*p)) {
        return Ok(());
    }
    let joined = perms
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" or ");
    Err(ApiV2Err::forbidden(format!(
        "insufficient permission: {joined}"
    )))
}

fn authorize_any_for_company(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    perms: &[Permission],
) -> bomcad_erp_core::ErpResult<()> {
    if principal.is_agent {
        let joined = perms
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("|");
        return Err(bomcad_erp_core::ErpError::Unauthorized {
            actor: principal.actor.id.clone(),
            permission: joined,
            company: company.to_string(),
        });
    }
    Authorizer::check_any(&principal.actor, perms, company, None)
}

fn require_master_write_role_for_kind(
    principal: &AuthenticatedPrincipal,
    kind: EntityKind,
    action: MasterWriteAction,
) -> Result<(), ApiV2Err> {
    require_human_with_any_permission(principal, permissions_for_master_kind(kind, action))
}

fn authorize_master_write_erp(
    principal: &AuthenticatedPrincipal,
    company: &CompanyCode,
    kind: EntityKind,
    action: MasterWriteAction,
) -> bomcad_erp_core::ErpResult<()> {
    authorize_any_for_company(principal, company, permissions_for_master_kind(kind, action))
}

fn has_finance_or_admin_control(principal: &AuthenticatedPrincipal) -> bool {
    !principal.is_agent
        && (principal.actor.has_permission(Permission::PostJournal)
            || principal.actor.has_permission(Permission::ManageFinanceMaster)
            || principal.actor.has_permission(Permission::Admin))
}

fn has_procurement_po_issue_control(principal: &AuthenticatedPrincipal) -> bool {
    !principal.is_agent
        && (principal.actor.has_permission(Permission::ApprovePo)
            || principal.actor.has_permission(Permission::ManageProcurementMaster)
            || principal.actor.has_permission(Permission::ManageMasterData))
}

fn is_planner_only_item_editor(principal: &AuthenticatedPrincipal) -> bool {
    !principal.is_agent
        && principal.actor.has_permission(Permission::EditPlanningParams)
        && !principal.actor.has_permission(Permission::EditEngineeringMaster)
        && !principal.actor.has_permission(Permission::ManageFinanceMaster)
        && !principal.actor.has_permission(Permission::ManageMasterData)
        && !principal.actor.has_permission(Permission::Admin)
}

fn norm_opt_control(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn is_non_stock_po_category(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "non_stock" | "n" | "service" | "d")
}

fn validate_master_create_governance(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    kind: EntityKind,
    payload: &Value,
) -> Result<(), ApiV2Err> {
    match kind {
        EntityKind::Customer if !has_finance_or_admin_control(principal) => {
            if let Ok(c) = serde_json::from_value::<CustomerRecord>(payload.clone())
                && (c.credit_hold
                    || c.credit_limit.is_some()
                    || norm_opt_control(&c.delivery_block).is_some()
                    || norm_opt_control(&c.billing_block).is_some())
            {
                return Err(ApiV2Err::forbidden(
                    "Finance or Admin permission is required to set customer credit_limit, credit_hold, delivery_block, or billing_block.",
                ));
            }
        }
        EntityKind::SalesOrder if !has_finance_or_admin_control(principal) => {
            if let Ok(so) = serde_json::from_value::<SalesOrderRecord>(payload.clone())
                && norm_opt_control(&so.credit_status)
                    .is_some_and(|s| s.eq_ignore_ascii_case("released"))
            {
                return Err(ApiV2Err::forbidden(
                    "Finance or Admin permission is required to set credit_status = 'released' on a sales order.",
                ));
            }
        }
        EntityKind::PurchaseOrder => {
            if let Ok(po) = serde_json::from_value::<PurchaseOrderRecord>(payload.clone()) {
                if !has_procurement_po_issue_control(principal)
                    && po.status != PurchaseOrderStatus::Draft
                {
                    return Err(ApiV2Err::forbidden(
                        "Buyer approval is required to issue a purchase order; planners may only create draft purchase orders.",
                    ));
                }
                for line in &po.lines {
                    if !is_non_stock_po_category(&line.item_category) {
                        crate::v2::ops_routes::check_item_mmsta_block_db(
                            db,
                            line.item_id.as_str(),
                            po.plant_id.as_str(),
                            "PO",
                        )?;
                    }
                }
            }
        }
        EntityKind::WorkOrder => {
            if let Ok(wo) = serde_json::from_value::<WorkOrderRecord>(payload.clone()) {
                crate::v2::ops_routes::check_item_mmsta_block_db(
                    db,
                    wo.item_id.as_str(),
                    wo.plant_id.as_str(),
                    "WO",
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_draft_revision_label(rev: &str) -> bool {
    let trimmed = rev.trim();
    if trimmed.is_empty() {
        return true;
    }
    let upper = trimmed.to_ascii_uppercase();
    upper == "0"
        || upper == "00"
        || upper == "DRAFT"
        || upper == "WIP"
        || upper == "PRELIM"
        || upper == "PRELIMINARY"
        || upper.starts_with("DRAFT-")
        || upper.starts_with("DRAFT_")
        || upper.starts_with("WIP-")
        || upper.starts_with("WIP_")
        || upper.ends_with("-DRAFT")
        || upper.ends_with("_DRAFT")
        || upper.ends_with("-WIP")
        || upper.ends_with("_WIP")
}

fn is_bom_or_routing_released(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &str,
    revision: &str,
    valid_from: Option<chrono::NaiveDate>,
    valid_to: Option<chrono::NaiveDate>,
) -> Result<bool, ApiV2Err> {
    let rev = revision.trim();
    if is_draft_revision_label(rev) {
        return Ok(false);
    }

    let item_matches_rev = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, part_id)?
                .filter(|s| s.data.company == *company)
                .and_then(|s| s.data.revision)
                .is_some_and(|r| r.as_str().trim().eq_ignore_ascii_case(rev)))
        })
        .map_err(map_erp_err_v2)?;
    if item_matches_rev {
        return Ok(true);
    }

    let implemented_ecos = db
        .list_ecos(company, Some(part_id), Some("implemented"))
        .map_err(map_erp_err_v2)?;
    if implemented_ecos.iter().any(|e| {
        e.from_rev.trim().eq_ignore_ascii_case(rev) || e.to_rev.trim().eq_ignore_ascii_case(rev)
    }) {
        return Ok(true);
    }

    let part_files = db
        .list_tenant_files(company, Some(part_id))
        .map_err(map_erp_err_v2)?;
    if part_files.iter().any(|f| {
        f.pdm_state.trim().eq_ignore_ascii_case("released")
            && f.revision
                .as_deref()
                .is_some_and(|r| r.trim().eq_ignore_ascii_case(rev))
    }) {
        return Ok(true);
    }

    let today = Utc::now().date_naive();
    if valid_to.is_some() || valid_from.is_some_and(|d| d <= today) {
        return Ok(true);
    }

    Ok(false)
}

fn load_live_ops_work_order(
    db: &TenantDb,
    company: &CompanyCode,
    wo_id: &str,
) -> Option<OpsWorkOrder> {
    let mut ops = OpsEngine::new("master-wo-guard");
    if ops.replay_orders_from_store(db, Some(company)).is_err() {
        return None;
    }
    ops.work_order(&WorkOrderId::new(wo_id)).cloned()
}

fn validate_work_order_wip_update(
    db: &TenantDb,
    cur: &WorkOrderRecord,
    incoming: &WorkOrderRecord,
) -> Result<(), ApiV2Err> {
    let live_ops = load_live_ops_work_order(db, &cur.company, &cur.id);

    let cur_terminal = matches!(
        cur.status,
        WorkOrderStatus::Completed | WorkOrderStatus::Closed | WorkOrderStatus::Cancelled
    );
    let ops_terminal = live_ops.as_ref().is_some_and(|op| {
        matches!(
            op.status,
            OpsWorkOrderStatus::Completed | OpsWorkOrderStatus::Closed
        )
    });
    let incoming_open = !matches!(
        incoming.status,
        WorkOrderStatus::Completed | WorkOrderStatus::Closed | WorkOrderStatus::Cancelled
    );
    if (cur_terminal && incoming.status != cur.status) || (ops_terminal && incoming_open) {
        return Err(ApiV2Err::conflict_with_details(
            format!(
                "Work order '{}' is '{}' and cannot be reopened or changed in status through Master Data. Manage work order lifecycle actions in Work Orders & Shop (COHV).",
                cur.id,
                cur.status.as_str()
            ),
            json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "existing_status": cur.status.as_str(),
                "requested_status": incoming.status.as_str(),
            }),
        ));
    }

    if incoming.qty_ordered <= Decimal::ZERO {
        return Err(ApiV2Err::validation(format!(
            "Work order '{}' qty_ordered must be greater than zero. Adjust production quantities in Work Orders & Shop (COHV).",
            cur.id
        )));
    }

    let effective_completed = cur.qty_completed.max(
        live_ops
            .as_ref()
            .map_or(Decimal::ZERO, |op| op.completed_qty),
    );
    if incoming.qty_ordered < effective_completed {
        return Err(ApiV2Err::conflict_with_details(
            format!(
                "Work order '{}' qty_ordered ({}) cannot be reduced below completed quantity ({}). Manage order quantities in Work Orders & Shop (COHV).",
                cur.id,
                incoming.qty_ordered.normalize(),
                effective_completed.normalize(),
            ),
            json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "qty_ordered": incoming.qty_ordered.normalize().to_string(),
                "qty_completed": effective_completed.normalize().to_string(),
            }),
        ));
    }

    let mut cur_issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut cur_req_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    for comp in &cur.components {
        *cur_issued_by_part
            .entry(comp.part_id.clone())
            .or_insert(Decimal::ZERO) += comp.qty_issued;
        *cur_req_by_part
            .entry(comp.part_id.clone())
            .or_insert(Decimal::ZERO) += comp.qty_required;
    }

    let mut ops_issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    if let Some(ref op) = live_ops {
        for res in &op.reservations {
            *ops_issued_by_part
                .entry(res.part_id.clone())
                .or_insert(Decimal::ZERO) += res.issued_qty;
        }
    }

    let mut inc_issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut inc_req_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    for comp in &incoming.components {
        *inc_issued_by_part
            .entry(comp.part_id.clone())
            .or_insert(Decimal::ZERO) += comp.qty_issued;
        *inc_req_by_part
            .entry(comp.part_id.clone())
            .or_insert(Decimal::ZERO) += comp.qty_required;
    }

    let all_comp_parts: BTreeSet<PartId> = cur_issued_by_part
        .keys()
        .chain(ops_issued_by_part.keys())
        .chain(inc_issued_by_part.keys())
        .cloned()
        .collect();
    for part_id in &all_comp_parts {
        let cur_iss = cur_issued_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let ops_iss = ops_issued_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let inc_iss = inc_issued_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let effective_issued = cur_iss.max(ops_iss);

        if cur_iss > Decimal::ZERO && !inc_req_by_part.contains_key(part_id) {
            return Err(ApiV2Err::conflict_with_details(
                format!(
                    "Component '{}' has {} issued on work order '{}' and cannot be removed via Master Data. Manage kitting and returns in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    cur_iss.normalize(),
                    cur.id,
                ),
                json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "qty_issued": cur_iss.normalize().to_string(),
                }),
            ));
        }
        if ops_iss > Decimal::ZERO
            && !inc_req_by_part.contains_key(part_id)
            && (cur_req_by_part.contains_key(part_id) || !incoming.components.is_empty())
        {
            return Err(ApiV2Err::conflict_with_details(
                format!(
                    "Component '{}' has {} issued in shop-floor WIP on work order '{}' and cannot be removed via Master Data. Manage kitting and returns in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    ops_iss.normalize(),
                    cur.id,
                ),
                json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "qty_issued": ops_iss.normalize().to_string(),
                }),
            ));
        }
        if inc_iss != cur_iss {
            return Err(ApiV2Err::conflict_with_details(
                format!(
                    "Component '{}' qty_issued on work order '{}' cannot be modified directly via Master Data (existing {}, requested {}). Post material issues or returns in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    cur.id,
                    cur_iss.normalize(),
                    inc_iss.normalize(),
                ),
                json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "existing_qty_issued": cur_iss.normalize().to_string(),
                    "requested_qty_issued": inc_iss.normalize().to_string(),
                }),
            ));
        }
        if let Some(&inc_req) = inc_req_by_part.get(part_id)
            && effective_issued > Decimal::ZERO
            && inc_req < effective_issued
        {
            return Err(ApiV2Err::conflict_with_details(
                format!(
                    "Component '{}' qty_required ({}) on work order '{}' cannot be reduced below issued quantity ({}). Manage component requirements in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    inc_req.normalize(),
                    cur.id,
                    effective_issued.normalize(),
                ),
                json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "qty_required": inc_req.normalize().to_string(),
                    "qty_issued": effective_issued.normalize().to_string(),
                }),
            ));
        }
    }

    let cost_checks = [
        (
            "actual_material_cost",
            cur.actual_material_cost,
            incoming.actual_material_cost,
        ),
        (
            "actual_labor_cost",
            cur.actual_labor_cost,
            incoming.actual_labor_cost,
        ),
        (
            "actual_overhead_cost",
            cur.actual_overhead_cost,
            incoming.actual_overhead_cost,
        ),
        (
            "actual_outside_cost",
            cur.actual_outside_cost,
            incoming.actual_outside_cost,
        ),
        (
            "actual_scrap_cost",
            cur.actual_scrap_cost,
            incoming.actual_scrap_cost,
        ),
    ];
    for (field, cur_val, inc_val) in cost_checks {
        if inc_val < Decimal::ZERO {
            return Err(ApiV2Err::validation(format!(
                "Work order '{}' {field} cannot be negative.",
                cur.id
            )));
        }
        if cur_val > Decimal::ZERO && inc_val < cur_val {
            return Err(ApiV2Err::conflict_with_details(
                format!(
                    "Work order '{}' {field} ({}) cannot be reduced or zeroed via Master Data (requested {}). Post WIP cost adjustments or settlement in Work Orders & Shop (COHV).",
                    cur.id,
                    cur_val.normalize(),
                    inc_val.normalize(),
                ),
                json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "field": field,
                    "existing": cur_val.normalize().to_string(),
                    "requested": inc_val.normalize().to_string(),
                }),
            ));
        }
    }

    let has_any_issued = cur_issued_by_part.values().any(|q| *q > Decimal::ZERO)
        || ops_issued_by_part.values().any(|q| *q > Decimal::ZERO);
    let has_any_actual_cost = cur.actual_material_cost != Decimal::ZERO
        || cur.actual_labor_cost != Decimal::ZERO
        || cur.actual_overhead_cost != Decimal::ZERO
        || cur.actual_outside_cost != Decimal::ZERO
        || cur.actual_scrap_cost != Decimal::ZERO
        || live_ops.as_ref().is_some_and(|op| {
            op.wip_material_cost != Decimal::ZERO
                || op.wip_labor_cost != Decimal::ZERO
                || op.wip_machine_cost != Decimal::ZERO
                || op.wip_scrapped_cost != Decimal::ZERO
                || op.current_wip_balance() != Decimal::ZERO
        });
    if incoming.status == WorkOrderStatus::Cancelled
        && cur.status != WorkOrderStatus::Cancelled
        && (effective_completed > Decimal::ZERO || has_any_issued || has_any_actual_cost)
    {
        return Err(ApiV2Err::conflict_with_details(
            format!(
                "Work order '{}' has posted WIP or production activity and cannot be cancelled via Master Data. Use Work Orders & Shop (COHV).",
                cur.id
            ),
            json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "existing_status": cur.status.as_str(),
                "requested_status": incoming.status.as_str(),
            }),
        ));
    }

    Ok(())
}

fn validate_work_order_wip_archive(db: &TenantDb, cur: &WorkOrderRecord) -> Result<(), ApiV2Err> {
    let live_ops = load_live_ops_work_order(db, &cur.company, &cur.id);
    let mut reasons: Vec<&'static str> = Vec::new();

    if matches!(
        cur.status,
        WorkOrderStatus::Released | WorkOrderStatus::InProgress
    ) || live_ops.as_ref().is_some_and(|op| {
        matches!(
            op.status,
            OpsWorkOrderStatus::Released
                | OpsWorkOrderStatus::Kitted
                | OpsWorkOrderStatus::InProgress
        )
    }) {
        reasons.push("active_work_order_status");
    }

    if cur.qty_completed > Decimal::ZERO
        || live_ops
            .as_ref()
            .is_some_and(|op| op.completed_qty > Decimal::ZERO)
    {
        reasons.push("completed_quantity_posted");
    }

    if cur.components.iter().any(|c| c.qty_issued > Decimal::ZERO)
        || live_ops
            .as_ref()
            .is_some_and(|op| op.reservations.iter().any(|r| r.issued_qty > Decimal::ZERO))
    {
        reasons.push("component_material_issued");
    }

    if cur.actual_material_cost != Decimal::ZERO
        || cur.actual_labor_cost != Decimal::ZERO
        || cur.actual_overhead_cost != Decimal::ZERO
        || cur.actual_outside_cost != Decimal::ZERO
        || cur.actual_scrap_cost != Decimal::ZERO
        || live_ops.as_ref().is_some_and(|op| {
            op.wip_material_cost != Decimal::ZERO
                || op.wip_labor_cost != Decimal::ZERO
                || op.wip_machine_cost != Decimal::ZERO
                || op.wip_scrapped_cost != Decimal::ZERO
                || op.current_wip_balance() != Decimal::ZERO
        })
    {
        reasons.push("actual_wip_cost_posted");
    }

    if !reasons.is_empty() {
        return Err(ApiV2Err::conflict_with_details(
            format!(
                "Work order '{}' cannot be archived because it has active production or WIP activity ({}). Close or cancel it in Work Orders & Shop (COHV).",
                cur.id,
                reasons.join(", ")
            ),
            json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "status": cur.status.as_str(),
                "reasons": reasons,
            }),
        ));
    }

    Ok(())
}

fn validate_master_update_governance(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    kind: EntityKind,
    path_id: &str,
    payload: &Value,
) -> Result<(), ApiV2Err> {
    match kind {
        EntityKind::Item if is_planner_only_item_editor(principal) => {
            if let Ok(incoming) = serde_json::from_value::<ItemRecord>(payload.clone())
                && let Some(existing) = db
                    .with_reader(|conn| MasterStore::get::<ItemRecord>(conn, path_id))
                    .map_err(map_erp_err_v2)?
            {
                let cur = &existing.data;
                let mut forbidden_fields: Vec<&'static str> = Vec::new();
                if incoming.name.trim() != cur.name.trim() {
                    forbidden_fields.push("name");
                }
                if incoming.description.trim() != cur.description.trim() {
                    forbidden_fields.push("description");
                }
                if incoming.sku.trim() != cur.sku.trim() {
                    forbidden_fields.push("sku");
                }
                if incoming.revision.as_ref().map(|r| r.as_str().trim())
                    != cur.revision.as_ref().map(|r| r.as_str().trim())
                {
                    forbidden_fields.push("revision");
                }
                if incoming.standard_unit_cost_6dp != cur.standard_unit_cost_6dp {
                    forbidden_fields.push("standard_unit_cost_6dp");
                }
                if incoming.default_sell_price != cur.default_sell_price {
                    forbidden_fields.push("default_sell_price");
                }
                if incoming.revenue_account != cur.revenue_account {
                    forbidden_fields.push("revenue_account");
                }
                if incoming.cogs_account != cur.cogs_account {
                    forbidden_fields.push("cogs_account");
                }
                if incoming.inventory_account != cur.inventory_account {
                    forbidden_fields.push("inventory_account");
                }
                if norm_opt_control(&incoming.valuation_method)
                    != norm_opt_control(&cur.valuation_method)
                {
                    forbidden_fields.push("valuation_method");
                }
                if incoming.kind != cur.kind {
                    forbidden_fields.push("kind");
                }
                if incoming.base_unit != cur.base_unit {
                    forbidden_fields.push("base_unit");
                }
                if norm_opt_control(&incoming.cad_file) != norm_opt_control(&cur.cad_file) {
                    forbidden_fields.push("cad_file");
                }
                if norm_opt_control(&incoming.cad_digest) != norm_opt_control(&cur.cad_digest) {
                    forbidden_fields.push("cad_digest");
                }
                if norm_opt_control(&incoming.cad_part_id) != norm_opt_control(&cur.cad_part_id) {
                    forbidden_fields.push("cad_part_id");
                }
                if !forbidden_fields.is_empty() {
                    return Err(ApiV2Err::forbidden(format!(
                        "Engineering or Finance permission is required to modify item field(s): {}. Planners may edit planning parameters only.",
                        forbidden_fields.join(", ")
                    )));
                }
            }
        }
        EntityKind::Bom => {
            if let Some(existing) = db
                .with_reader(|conn| MasterStore::get::<BomRecord>(conn, path_id))
                .map_err(map_erp_err_v2)?
                && is_bom_or_routing_released(
                    db,
                    &existing.data.company,
                    existing.data.parent_item_id.as_str(),
                    existing.data.revision.as_str(),
                    existing.data.valid_from,
                    existing.data.valid_to,
                )?
            {
                return Err(ApiV2Err::conflict_with_details(
                    "Released BOM/Routing cannot be edited in place; create an ECO or a new Draft revision",
                    json!({
                        "entity_kind": "bom",
                        "id": existing.data.id,
                        "part_id": existing.data.parent_item_id.as_str(),
                        "revision": existing.data.revision.as_str(),
                    }),
                ));
            }
        }
        EntityKind::Routing => {
            if let Some(existing) = db
                .with_reader(|conn| MasterStore::get::<RoutingRecord>(conn, path_id))
                .map_err(map_erp_err_v2)?
                && is_bom_or_routing_released(
                    db,
                    &existing.data.company,
                    existing.data.item_id.as_str(),
                    existing.data.revision.as_str(),
                    None,
                    None,
                )?
            {
                return Err(ApiV2Err::conflict_with_details(
                    "Released BOM/Routing cannot be edited in place; create an ECO or a new Draft revision",
                    json!({
                        "entity_kind": "routing",
                        "id": existing.data.id,
                        "part_id": existing.data.item_id.as_str(),
                        "revision": existing.data.revision.as_str(),
                    }),
                ));
            }
        }
        EntityKind::Customer if !has_finance_or_admin_control(principal) => {
            if let Ok(incoming) = serde_json::from_value::<CustomerRecord>(payload.clone())
                && let Some(existing) = db
                    .with_reader(|conn| MasterStore::get::<CustomerRecord>(conn, path_id))
                    .map_err(map_erp_err_v2)?
            {
                let cur = &existing.data;
                if incoming.credit_limit != cur.credit_limit
                    || incoming.credit_hold != cur.credit_hold
                    || norm_opt_control(&incoming.delivery_block)
                        != norm_opt_control(&cur.delivery_block)
                    || norm_opt_control(&incoming.billing_block)
                        != norm_opt_control(&cur.billing_block)
                {
                    return Err(ApiV2Err::forbidden(
                        "Finance or Admin permission is required to modify customer credit_limit, credit_hold, delivery_block, or billing_block.",
                    ));
                }
            }
        }
        EntityKind::SalesOrder if !has_finance_or_admin_control(principal) => {
            if let Ok(incoming) = serde_json::from_value::<SalesOrderRecord>(payload.clone())
                && let Some(existing) = db
                    .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, path_id))
                    .map_err(map_erp_err_v2)?
            {
                let cur = &existing.data;
                if norm_opt_control(&incoming.credit_status)
                    != norm_opt_control(&cur.credit_status)
                    || norm_opt_control(&incoming.delivery_block)
                        != norm_opt_control(&cur.delivery_block)
                    || norm_opt_control(&incoming.billing_block)
                        != norm_opt_control(&cur.billing_block)
                {
                    return Err(ApiV2Err::forbidden(
                        "Finance or Admin permission is required to modify sales order credit_status, delivery_block, or billing_block. Request a governed block release instead.",
                    ));
                }
            }
        }
        EntityKind::PurchaseOrder if !has_procurement_po_issue_control(principal) => {
            if let Ok(incoming) = serde_json::from_value::<PurchaseOrderRecord>(payload.clone()) {
                if incoming.status != PurchaseOrderStatus::Draft {
                    return Err(ApiV2Err::forbidden(
                        "Buyer approval is required to issue a purchase order; planners may only edit draft purchase orders.",
                    ));
                }
                if let Some(existing) = db
                    .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, path_id))
                    .map_err(map_erp_err_v2)?
                    && existing.data.status != PurchaseOrderStatus::Draft
                {
                    return Err(ApiV2Err::forbidden(
                        "Buyer approval is required to modify an issued or closed purchase order.",
                    ));
                }
            }
        }
        EntityKind::WorkOrder => {
            if let Ok(incoming) = serde_json::from_value::<WorkOrderRecord>(payload.clone())
                && let Some(existing) = db
                    .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, path_id))
                    .map_err(map_erp_err_v2)?
            {
                authorize_master_write_erp(
                    principal,
                    &existing.data.company,
                    kind,
                    MasterWriteAction::Update,
                )
                .map_err(map_erp_err_v2)?;
                validate_work_order_wip_update(db, &existing.data, &incoming)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_if_match_version(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(header::IF_MATCH)?.to_str().ok()?.trim();
    let stripped = raw
        .strip_prefix("W/")
        .unwrap_or(raw)
        .trim_matches('"')
        .trim();
    stripped.parse::<u64>().ok()
}

fn extract_put_version_and_payload(
    headers: &HeaderMap,
    query: &VersionQuery,
    raw_body: Value,
) -> Result<(u64, Value), ApiV2Err> {
    let body_version = raw_body
        .as_object()
        .and_then(|obj| obj.get("expected_version"))
        .and_then(Value::as_u64);

    let expected_version = body_version
        .or(query.expected_version)
        .or_else(|| parse_if_match_version(headers))
        .ok_or_else(|| {
            ApiV2Err::validation(
                "missing required expected_version for optimistic concurrency update",
            )
        })?;

    let payload = match raw_body {
        Value::Object(mut map) => {
            if map.get("data").is_some_and(Value::is_object) {
                map.remove("data").unwrap_or(Value::Null)
            } else {
                map.remove("expected_version");
                Value::Object(map)
            }
        }
        other => other,
    };

    Ok((expected_version, payload))
}

fn extract_optional_version(
    headers: &HeaderMap,
    query: &VersionQuery,
    body: &[u8],
) -> Result<Option<u64>, ApiV2Err> {
    if let Some(v) = query.expected_version {
        return Ok(Some(v));
    }
    if !body.is_empty() {
        let parsed: VersionBody = parse_json_body(body)?;
        if let Some(v) = parsed.expected_version {
            return Ok(Some(v));
        }
    }
    if let Some(v) = parse_if_match_version(headers) {
        return Ok(Some(v));
    }
    Ok(None)
}

fn extract_delete_version(
    headers: &HeaderMap,
    query: &VersionQuery,
    body: &[u8],
) -> Result<u64, ApiV2Err> {
    extract_optional_version(headers, query, body)?.ok_or_else(|| {
        ApiV2Err::validation(
            "missing required expected_version for optimistic concurrency archive/restore",
        )
    })
}

fn create_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    payload: Value,
) -> Result<(Value, String, String, u64), ApiV2Err> {
    let entity: T = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid {} payload: {e}", T::KIND)))?;
    let company = CompanyCode::new(entity.company_code());
    authorize_master_write_erp(principal, &company, T::KIND, MasterWriteAction::Create)
        .map_err(map_erp_err_v2)?;

    let stored: StoredEntity<T> = db
        .with_writer_tx(|tx| MasterStore::create(tx, &entity))
        .map_err(map_erp_err_v2)?;
    let id = stored.id.clone();
    let company_str = stored.company.as_str().to_string();
    let version = stored.version;
    let json_val = serde_json::to_value(&stored)
        .map_err(|_| ApiV2Err::internal("failed serializing created entity"))?;
    Ok((json_val, id, company_str, version))
}

fn get_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    id: &str,
) -> Result<Value, ApiV2Err> {
    let stored = db
        .with_reader(|conn| MasterStore::get::<T>(conn, id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| ApiV2Err::not_found(format!("{}:{id} not found", T::KIND)))?;

    principal
        .authorize(&stored.company, Permission::ReadAll)
        .map_err(map_erp_err_v2)?;

    serde_json::to_value(&stored)
        .map_err(|_| ApiV2Err::internal("failed serializing master entity"))
}

fn update_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    path_id: &str,
    expected_version: u64,
    payload: Value,
) -> Result<(Value, String, String, u64), ApiV2Err> {
    let entity: T = serde_json::from_value(payload)
        .map_err(|e| ApiV2Err::validation(format!("invalid {} payload: {e}", T::KIND)))?;
    if entity.entity_id().trim() != path_id.trim() {
        return Err(ApiV2Err::validation(format!(
            "entity id '{}' in body does not match path id '{}'",
            entity.entity_id(),
            path_id
        )));
    }

    let incoming_company = CompanyCode::new(entity.company_code());
    authorize_master_write_erp(
        principal,
        &incoming_company,
        T::KIND,
        MasterWriteAction::Update,
    )
    .map_err(map_erp_err_v2)?;

    let stored: StoredEntity<T> = db
        .with_writer_tx(|tx| {
            if let Some(existing) = MasterStore::get_raw(tx, T::KIND, path_id)? {
                authorize_master_write_erp(
                    principal,
                    &existing.company,
                    T::KIND,
                    MasterWriteAction::Update,
                )?;
            }
            MasterStore::update(tx, &entity, expected_version)
        })
        .map_err(map_erp_err_v2)?;

    let id = stored.id.clone();
    let company_str = stored.company.as_str().to_string();
    let version = stored.version;
    let json_val = serde_json::to_value(&stored)
        .map_err(|_| ApiV2Err::internal("failed serializing updated entity"))?;
    Ok((json_val, id, company_str, version))
}

fn list_typed<T: MasterEntity>(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    params: &MasterListParams,
) -> Result<Value, ApiV2Err> {
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }

    let requested_company = params
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if let Some(ref co) = requested_company {
        principal
            .authorize(&CompanyCode::new(co), Permission::ReadAll)
            .map_err(map_erp_err_v2)?;
    }

    let multi_company_restricted =
        requested_company.is_none() && principal.actor.allowed_companies.len() > 1;

    if multi_company_restricted {
        let query = ListQuery {
            company: None,
            status: params.status.clone(),
            include_archived: params.include_archived,
            parent_id: params.parent_id.clone(),
            code: params.code.clone(),
            search: params.search.clone(),
            limit: Some(1_000),
            offset: 0,
        };
        let all_page = db
            .with_reader(|conn| MasterStore::list::<T>(conn, &query))
            .map_err(map_erp_err_v2)?;
        let filtered: Vec<StoredEntity<T>> = all_page
            .items
            .into_iter()
            .filter(|item| principal.actor.can_access_scope(&item.company, None))
            .collect();
        let total = filtered.len() as u64;
        let limit = params.limit.unwrap_or(50).min(1_000);
        let offset = params.offset.unwrap_or(0);
        let items: Vec<StoredEntity<T>> = filtered.into_iter().skip(offset).take(limit).collect();
        let page = ListPage {
            items,
            total,
            limit,
            offset,
        };
        return serde_json::to_value(&page)
            .map_err(|_| ApiV2Err::internal("failed serializing entity list"));
    }

    let effective_company = requested_company.or_else(|| {
        if principal.actor.allowed_companies.len() == 1 {
            Some(principal.actor.allowed_companies[0].as_str().to_string())
        } else {
            None
        }
    });

    let query = ListQuery {
        company: effective_company,
        status: params.status.clone(),
        include_archived: params.include_archived,
        parent_id: params.parent_id.clone(),
        code: params.code.clone(),
        search: params.search.clone(),
        limit: params.limit,
        offset: params.offset.unwrap_or(0),
    };
    let page = db
        .with_reader(|conn| MasterStore::list::<T>(conn, &query))
        .map_err(map_erp_err_v2)?;
    serde_json::to_value(&page).map_err(|_| ApiV2Err::internal("failed serializing entity list"))
}

fn publish_master_write(
    state: &V2State,
    tenant: &str,
    action: &str,
    entity_kind: &str,
    id: &str,
    company: &str,
    version: Option<u64>,
    actor: &str,
) {
    state.publish_tenant_event(
        tenant,
        json!({
            "kind": "master.changed",
            "event": "master.changed",
            "tenant": tenant,
            "action": action,
            "entity_kind": entity_kind,
            "id": id,
            "company": company,
            "version": version,
            "actor": actor,
            "occurred_at": Utc::now(),
        }),
    );
}

// ============================================================================
// 21-Entity Transactional CRUD Handlers
// ============================================================================

/// `GET /api/v2/tenants/{tenant}/master/{kind}` — lists master entities with filtering & pagination.
pub async fn list_master_entities(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug)): AxumPath<(String, String)>,
    Query(params): Query<MasterListParams>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let page = dispatch_master_entity!(kind, list_typed, &db, &principal, &params)?;
    ok_v2(page)
}

/// `POST /api/v2/tenants/{tenant}/master/{kind}` — validates and creates a master entity at `version = 1`.
pub async fn create_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug)): AxumPath<(String, String)>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    require_master_write_role_for_kind(&principal, kind, MasterWriteAction::Create)?;
    let payload: Value = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    validate_master_create_governance(&db, &principal, kind, &payload)?;

    let (stored_json, id, company, version) =
        dispatch_master_entity!(kind, create_typed, &db, &principal, payload)?;
    publish_master_write(
        &state,
        &tenant,
        "created",
        kind.as_str(),
        &id,
        &company,
        Some(version),
        &principal.user_id,
    );
    created_v2(stored_json)
}

/// `GET /api/v2/tenants/{tenant}/master/{kind}/{id}` — fetches a single master entity by ID.
pub async fn get_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let stored_json = dispatch_master_entity!(kind, get_typed, &db, &principal, &id)?;
    ok_v2(stored_json)
}

/// `PUT /api/v2/tenants/{tenant}/master/{kind}/{id}` — replaces an entity with CAS `expected_version`.
pub async fn update_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
    Query(version_query): Query<VersionQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    require_master_write_role_for_kind(&principal, kind, MasterWriteAction::Update)?;
    let raw_body: Value = parse_json_body(&body)?;
    let (expected_version, payload) =
        extract_put_version_and_payload(&headers, &version_query, raw_body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    validate_master_update_governance(&db, &principal, kind, &id, &payload)?;

    let (stored_json, entity_id, company, new_version) = dispatch_master_entity!(
        kind,
        update_typed,
        &db,
        &principal,
        &id,
        expected_version,
        payload
    )?;
    publish_master_write(
        &state,
        &tenant,
        "updated",
        kind.as_str(),
        &entity_id,
        &company,
        Some(new_version),
        &principal.user_id,
    );
    ok_v2(stored_json)
}

/// `DELETE /api/v2/tenants/{tenant}/master/{kind}/{id}` — soft-archives an entity with CAS `expected_version`.
pub async fn archive_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
    Query(version_query): Query<VersionQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    require_master_write_role_for_kind(&principal, kind, MasterWriteAction::Archive)?;
    let expected_version = extract_delete_version(&headers, &version_query, &body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    if kind == EntityKind::WorkOrder
        && let Some(existing) = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &id))
            .map_err(map_erp_err_v2)?
    {
        authorize_master_write_erp(
            &principal,
            &existing.data.company,
            kind,
            MasterWriteAction::Archive,
        )
        .map_err(map_erp_err_v2)?;
        validate_work_order_wip_archive(&db, &existing.data)?;
    }

    let (new_version, company_str) = db
        .with_writer_tx(|tx| {
            let mut company_str = String::new();
            if let Some(existing) = MasterStore::get_raw(tx, kind, &id)? {
                authorize_master_write_erp(
                    &principal,
                    &existing.company,
                    kind,
                    MasterWriteAction::Archive,
                )?;
                company_str = existing.company.as_str().to_string();
            }
            let ver = MasterStore::archive(tx, kind, &id, expected_version)?;
            Ok((ver, company_str))
        })
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "archived",
        kind.as_str(),
        &id,
        &company_str,
        Some(new_version),
        &principal.user_id,
    );

    ok_v2(json!({
        "entity_kind": kind,
        "id": id,
        "status": "archived",
        "archived": true,
        "version": new_version,
    }))
}

/// `POST /api/v2/tenants/{tenant}/master/{kind}/{id}/restore` — restores a soft-deleted (archived)
/// entity cleanly, enforcing CAS `expected_version` (`409 CONFLICT` on mismatch) whenever supplied.
pub async fn restore_master_entity(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, kind_slug, id)): AxumPath<(String, String, String)>,
    Query(version_query): Query<VersionQuery>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }
    let kind = parse_entity_slug(&kind_slug)
        .ok_or_else(|| ApiV2Err::not_found(format!("unknown master entity kind '{kind_slug}'")))?;
    require_master_write_role_for_kind(&principal, kind, MasterWriteAction::Restore)?;
    let supplied_version = extract_optional_version(&headers, &version_query, &body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let (new_version, company_str, restored_status) = db
        .with_writer_tx(|tx| {
            let existing = MasterStore::get_raw(tx, kind, &id)?
                .ok_or_else(|| bomcad_erp_core::ErpError::NotFound(format!("{kind}:{id}")))?;
            authorize_master_write_erp(
                &principal,
                &existing.company,
                kind,
                MasterWriteAction::Restore,
            )?;
            let company_str = existing.company.as_str().to_string();
            let target_version = match supplied_version {
                Some(v) => v,
                None => {
                    if existing.status != "archived" {
                        return Err(bomcad_erp_core::ErpError::Validation(format!(
                            "{kind}:{id} is not archived (current status: '{}')",
                            existing.status
                        )));
                    }
                    existing.version
                }
            };
            let ver = MasterStore::restore(tx, kind, &id, target_version)?;
            let status = MasterStore::get_raw(tx, kind, &id)?
                .map(|r| r.status)
                .unwrap_or_else(|| "active".to_string());
            Ok((ver, company_str, status))
        })
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "restored",
        kind.as_str(),
        &id,
        &company_str,
        Some(new_version),
        &principal.user_id,
    );

    ok_v2(json!({
        "entity_kind": kind,
        "id": id,
        "restored": true,
        "archived": false,
        "status": restored_status,
        "version": new_version,
    }))
}

// ============================================================================
// Chart of Accounts CRUD + Template Application
// ============================================================================

fn resolve_company_for_accounts(
    db: &TenantDb,
    principal: &AuthenticatedPrincipal,
    requested: Option<&str>,
    perms: &[Permission],
) -> Result<Option<String>, ApiV2Err> {
    let check = |co: &CompanyCode| -> bomcad_erp_core::ErpResult<()> {
        if perms == [Permission::ReadAll] {
            principal.authorize(co, Permission::ReadAll)
        } else {
            authorize_any_for_company(principal, co, perms)
        }
    };

    if let Some(co) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        check(&CompanyCode::new(co)).map_err(map_erp_err_v2)?;
        return Ok(Some(co.to_string()));
    }

    if principal.actor.allowed_companies.len() == 1 {
        let co = principal.actor.allowed_companies[0].clone();
        check(&co).map_err(map_erp_err_v2)?;
        return Ok(Some(co.as_str().to_string()));
    }

    if let Ok(known) = db.known_companies() {
        for co in known {
            if check(&co).is_ok() {
                return Ok(Some(co.as_str().to_string()));
            }
        }
    }

    let page = db
        .with_reader(|conn| MasterStore::list::<CompanyRecord>(conn, &ListQuery::default()))
        .map_err(map_erp_err_v2)?;
    for item in page.items {
        if check(&item.company).is_ok() {
            return Ok(Some(item.company.as_str().to_string()));
        }
    }

    Ok(None)
}

/// `GET /api/v2/tenants/{tenant}/master/accounts?company=&include_inactive=`
pub async fn list_accounts(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    Query(params): Query<AccountsListParams>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let Some(company) = resolve_company_for_accounts(
        &db,
        &principal,
        params.company.as_deref(),
        &[Permission::ReadAll],
    )?
    else {
        return ok_v2(json!({
            "company": Value::Null,
            "count": 0,
            "accounts": [],
        }));
    };

    let accounts = db
        .with_reader(|conn| MasterStore::list_accounts(conn, &company, params.include_inactive))
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": company,
        "count": accounts.len(),
        "accounts": accounts,
    }))
}

/// `GET /api/v2/tenants/{tenant}/master/accounts/{code}?company=`
pub async fn get_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    Query(params): Query<AccountCompanyParam>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let company = resolve_company_for_accounts(
        &db,
        &principal,
        params.company.as_deref(),
        &[Permission::ReadAll],
    )?
    .ok_or_else(|| ApiV2Err::validation("company query parameter is required"))?;

    let account = db
        .with_reader(|conn| MasterStore::get_account(conn, &company, &code))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("account '{code}' not found in company '{company}'"))
        })?;

    ok_v2(account)
}

/// `POST /api/v2/tenants/{tenant}/master/accounts` — creates or updates a COA account.
pub async fn upsert_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_with_any_permission(&principal, FINANCE_MASTER_PERMS)?;

    let input: UpsertAccountInput = parse_json_body(&body)?;
    authorize_any_for_company(&principal, &input.company, FINANCE_MASTER_PERMS)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let account = db
        .with_writer_tx(|tx| MasterStore::upsert_account(tx, &input))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "account_upserted",
        "account",
        account.code.as_str(),
        account.company.as_str(),
        None,
        &principal.user_id,
    );

    created_v2(account)
}

/// `PUT /api/v2/tenants/{tenant}/master/accounts/{code}` — updates a specific COA account.
pub async fn put_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_with_any_permission(&principal, FINANCE_MASTER_PERMS)?;

    let input: UpsertAccountInput = parse_json_body(&body)?;
    if input.code.as_str().trim() != code.trim() {
        return Err(ApiV2Err::validation(format!(
            "account code '{}' in body does not match path code '{}'",
            input.code.as_str(),
            code
        )));
    }
    authorize_any_for_company(&principal, &input.company, FINANCE_MASTER_PERMS)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let account = db
        .with_writer_tx(|tx| MasterStore::upsert_account(tx, &input))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "account_upserted",
        "account",
        account.code.as_str(),
        account.company.as_str(),
        None,
        &principal.user_id,
    );

    ok_v2(account)
}

/// `POST /api/v2/tenants/{tenant}/master/accounts/apply-template` — idempotently seeds an industry COA template.
pub async fn apply_coa_template(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_with_any_permission(&principal, FINANCE_MASTER_PERMS)?;

    let req: ApplyTemplateRequest = parse_json_body(&body)?;
    let company = req.company.trim().to_string();
    if company.is_empty() {
        return Err(ApiV2Err::validation("company must not be empty"));
    }
    authorize_any_for_company(&principal, &CompanyCode::new(&company), FINANCE_MASTER_PERMS)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let accounts = db
        .with_writer_tx(|tx| MasterStore::seed_coa_for_profile(tx, &company, req.business_profile))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "coa_template_applied",
        "account",
        req.business_profile.as_str(),
        &company,
        None,
        &principal.user_id,
    );

    ok_v2(json!({
        "company": company,
        "business_profile": req.business_profile,
        "count": accounts.len(),
        "accounts": accounts,
    }))
}

/// `DELETE /api/v2/tenants/{tenant}/master/accounts/{code}?company=` — deactivates an unused account;
/// strictly blocks deactivation of control accounts holding a non-zero GL balance.
pub async fn deactivate_account(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, code)): AxumPath<(String, String)>,
    Query(params): Query<AccountCompanyParam>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    require_human_with_any_permission(&principal, FINANCE_MASTER_PERMS)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_for_accounts(
        &db,
        &principal,
        params.company.as_deref(),
        FINANCE_MASTER_PERMS,
    )?
    .ok_or_else(|| ApiV2Err::validation("company query parameter is required"))?;

    let trimmed_code = code.trim();
    let balance = db
        .query_gl_balances(&CompanyCode::new(&company), None)
        .map_err(map_erp_err_v2)?
        .into_iter()
        .filter(|row| row.account_code == trimmed_code)
        .fold(Decimal::ZERO, |acc, row| {
            let dr = Decimal::from_str(&row.functional_debit_str).unwrap_or(Decimal::ZERO);
            let cr = Decimal::from_str(&row.functional_credit_str).unwrap_or(Decimal::ZERO);
            acc + (dr - cr)
        });

    let deactivated = db
        .with_writer_tx(|tx| MasterStore::deactivate_account(tx, &company, trimmed_code, balance))
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "account_deactivated",
        "account",
        deactivated.code.as_str(),
        deactivated.company.as_str(),
        None,
        &principal.user_id,
    );

    ok_v2(deactivated)
}

// ============================================================================
// Auto-Numbering Sequences
// ============================================================================

/// `POST /api/v2/tenants/{tenant}/master/sequences/next` — atomically allocates the next
/// formatted document number (e.g. `PO-2026-0001`).
pub async fn next_sequence_number(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath(tenant): AxumPath<String>,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent {
        return Err(ApiV2Err::forbidden(
            "agent tokens are strictly read-only on master data mutations",
        ));
    }

    let req: NextSequenceRequest = parse_json_body(&body)?;
    let company = req.company.trim().to_string();
    let prefix = req.prefix.trim().to_ascii_uppercase();
    if company.is_empty() {
        return Err(ApiV2Err::validation("company must not be empty"));
    }
    if prefix.is_empty() {
        return Err(ApiV2Err::validation("prefix must not be empty"));
    }
    let seq_perms = permissions_for_sequence_prefix(&prefix);
    require_human_with_any_permission(&principal, seq_perms)?;
    authorize_any_for_company(&principal, &CompanyCode::new(&company), seq_perms)
        .map_err(map_erp_err_v2)?;

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let number = db
        .with_writer_tx(|tx| match req.year {
            Some(year) => MasterStore::next_number_for_year(tx, &company, &prefix, year),
            None => MasterStore::next_number(tx, &company, &prefix),
        })
        .map_err(map_erp_err_v2)?;

    publish_master_write(
        &state,
        &tenant,
        "sequence_allocated",
        "sequence",
        &number,
        &company,
        None,
        &principal.user_id,
    );

    ok_v2(json!({
        "company": company,
        "prefix": prefix,
        "number": number,
    }))
}

// ============================================================================
// Multi-Level Reverse-BOM Where-Used (SAP CS15)
// ============================================================================

fn list_all_for_company<T: MasterEntity>(
    db: &TenantDb,
    company: &str,
) -> Result<Vec<T>, ApiV2Err> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.to_string()),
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

#[derive(Debug, Clone)]
struct ReverseBomEdge {
    bom_id: String,
    parent_part_id: String,
    parent_rev: String,
    qty_per: Decimal,
    effective_qty_per: Decimal,
    unit: String,
}

/// Computes multi-level reverse-BOM where-used (`CS15`) via cycle-safe BFS up to 16 levels,
/// enriched with parent item metadata and open Work Order / Sales Order impact counts.
pub fn compute_item_where_used(
    db: &TenantDb,
    company: &str,
    part_id: &str,
) -> Result<Value, ApiV2Err> {
    let trimmed_id = part_id.trim();
    if trimmed_id.is_empty() {
        return Err(ApiV2Err::validation("item id must not be empty"));
    }

    let items = list_all_for_company::<ItemRecord>(db, company)?;
    let boms = list_all_for_company::<BomRecord>(db, company)?;
    let work_orders = list_all_for_company::<WorkOrderRecord>(db, company)?;
    let sales_orders = list_all_for_company::<SalesOrderRecord>(db, company)?;

    let item_by_id: BTreeMap<&str, &ItemRecord> = items
        .iter()
        .map(|i| (i.id.as_str(), i))
        .collect();

    // Resolve canonical PartId (allowing either item ID or SKU lookup).
    let root_part_id = if item_by_id.contains_key(trimmed_id) {
        trimmed_id.to_string()
    } else if let Some(by_sku) = items
        .iter()
        .find(|i| i.sku.eq_ignore_ascii_case(trimmed_id))
    {
        by_sku.id.as_str().to_string()
    } else {
        trimmed_id.to_string()
    };

    // Index live open Work Orders and open Sales Orders per parent part ID.
    let mut open_wo_ids_by_part: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for wo in &work_orders {
        if matches!(
            wo.status,
            WorkOrderStatus::Planned
                | WorkOrderStatus::Released
                | WorkOrderStatus::InProgress
                | WorkOrderStatus::OnHold
        ) {
            open_wo_ids_by_part
                .entry(wo.item_id.as_str().to_string())
                .or_default()
                .push(wo.id.clone());
        }
    }
    for ids in open_wo_ids_by_part.values_mut() {
        ids.sort();
        ids.dedup();
    }

    let mut open_so_ids_by_part: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for so in &sales_orders {
        if !matches!(
            so.status,
            SalesOrderStatus::Draft
                | SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
                | SalesOrderStatus::PartiallyShipped
        ) {
            continue;
        }
        let mut seen_parts_in_so: BTreeSet<String> = BTreeSet::new();
        for line in &so.lines {
            if line.qty_ordered > line.qty_shipped
                && seen_parts_in_so.insert(line.item_id.as_str().to_string())
            {
                open_so_ids_by_part
                    .entry(line.item_id.as_str().to_string())
                    .or_default()
                    .push(so.id.clone());
            }
        }
    }
    for ids in open_so_ids_by_part.values_mut() {
        ids.sort();
        ids.dedup();
    }

    // Build reverse adjacency map: child_part_id -> Vec<ReverseBomEdge>.
    let mut parents_by_child: BTreeMap<String, Vec<ReverseBomEdge>> = BTreeMap::new();
    for bom in &boms {
        let base = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &bom.lines {
            if line.is_by_product || line.qty_per <= Decimal::ZERO {
                continue;
            }
            let norm_qty = (line.qty_per / base).round_dp(6);
            let scrap_mult = Decimal::ONE + (line.component_scrap_pct / Decimal::from(100));
            let eff_qty = (norm_qty * scrap_mult).round_dp(6);
            parents_by_child
                .entry(line.component_item_id.as_str().to_string())
                .or_default()
                .push(ReverseBomEdge {
                    bom_id: bom.id.clone(),
                    parent_part_id: bom.parent_item_id.as_str().to_string(),
                    parent_rev: bom.revision.as_str().to_string(),
                    qty_per: norm_qty,
                    effective_qty_per: eff_qty,
                    unit: line.unit.to_string(),
                });
        }
    }
    for edges in parents_by_child.values_mut() {
        edges.sort_by(|a, b| {
            a.parent_part_id
                .cmp(&b.parent_part_id)
                .then_with(|| a.bom_id.cmp(&b.bom_id))
        });
    }

    // Cycle-safe multi-level BFS (max depth 16).
    let mut parents: Vec<Value> = Vec::new();
    let mut visited_edges: BTreeSet<(String, String, u32)> = BTreeSet::new();
    let mut expanded_nodes: BTreeSet<String> = BTreeSet::new();
    expanded_nodes.insert(root_part_id.clone());
    let mut queue: VecDeque<(String, u32, Decimal)> = VecDeque::new();
    queue.push_back((root_part_id.clone(), 0, Decimal::ONE));

    while let Some((cur, depth, cum_qty)) = queue.pop_front() {
        if depth >= 16 {
            continue;
        }
        if let Some(edges) = parents_by_child.get(&cur) {
            for edge in edges {
                if edge.parent_part_id == root_part_id {
                    continue;
                }
                let next_depth = depth + 1;
                let next_cum = (cum_qty * edge.effective_qty_per).round_dp(6);
                if visited_edges.insert((
                    edge.bom_id.clone(),
                    edge.parent_part_id.clone(),
                    next_depth,
                )) {
                    let parent_item = item_by_id.get(edge.parent_part_id.as_str()).copied();
                    let parent_name = parent_item
                        .map(|i| {
                            if !i.name.trim().is_empty() {
                                i.name.clone()
                            } else {
                                i.id.as_str().to_string()
                            }
                        })
                        .unwrap_or_else(|| edge.parent_part_id.clone());
                    let parent_rev = if !edge.parent_rev.trim().is_empty() {
                        edge.parent_rev.clone()
                    } else {
                        parent_item
                            .and_then(|i| i.revision.as_ref().map(|r| r.as_str().to_string()))
                            .unwrap_or_else(|| "A".to_string())
                    };
                    let wo_ids = open_wo_ids_by_part
                        .get(edge.parent_part_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    let so_ids = open_so_ids_by_part
                        .get(edge.parent_part_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    parents.push(json!({
                        "parent_part_id": edge.parent_part_id,
                        "parent_name": parent_name,
                        "parent_rev": parent_rev,
                        "via_child_part_id": cur,
                        "depth": next_depth,
                        "qty_per": edge.qty_per.normalize().to_string(),
                        "effective_qty_per": edge.effective_qty_per.normalize().to_string(),
                        "cumulative_qty_per": next_cum.normalize().to_string(),
                        "unit": edge.unit,
                        "bom_id": edge.bom_id,
                        "open_work_orders": wo_ids.len(),
                        "open_sales_orders": so_ids.len(),
                        "open_work_order_ids": wo_ids,
                        "open_sales_order_ids": so_ids,
                    }));
                }
                if expanded_nodes.insert(edge.parent_part_id.clone()) {
                    queue.push_back((edge.parent_part_id.clone(), next_depth, next_cum));
                }
            }
        }
    }

    Ok(json!({
        "part_id": root_part_id,
        "company": company,
        "total_parents": parents.len(),
        "parents": parents,
    }))
}

/// `GET /api/v2/tenants/{tenant}/master/items/{id}/where-used?company=`
///
/// Multi-level reverse-BOM (`CS15`) where-used explosion with cycle protection and live
/// open Work Order / Sales Order impact counts.
pub async fn get_item_where_used(
    State(state): State<Arc<V2State>>,
    headers: HeaderMap,
    AxumPath((tenant, part_id)): AxumPath<(String, String)>,
    Query(params): Query<ItemWhereUsedQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if !principal.actor.has_permission(Permission::ReadAll) {
        return Err(ApiV2Err::forbidden("insufficient permission: read_all"));
    }
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;

    let item_company_hint: Option<String> = if params
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        db.with_reader(|conn| Ok(MasterStore::get::<ItemRecord>(conn, part_id.trim())?.map(|s| s.company.as_str().to_string())))
            .map_err(map_erp_err_v2)?
    } else {
        None
    };

    let requested_co = params.company.as_deref().or(item_company_hint.as_deref());
    let company =
        resolve_company_for_accounts(&db, &principal, requested_co, &[Permission::ReadAll])?
            .ok_or_else(|| ApiV2Err::validation("company query parameter is required"))?;

    let payload = compute_item_where_used(&db, &company, &part_id)?;
    ok_v2(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn call_json(
        app: &axum::Router,
        method: Method,
        uri: &str,
        bearer: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).unwrap())
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        (status, parsed)
    }

    #[tokio::test]
    async fn master_restore_soft_deleted_entity_enforces_occ_and_restores_to_active_list() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "restore-co",
                "company_code": "RST1",
                "legal_name": "Restore Test Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let (st_c, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-co/master/customers",
            &owner_tok,
            Some(&json!({
                "id": "CUST-RST-1",
                "company": "RST1",
                "code": "C-RST-1",
                "name": "Restoreable Customer"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED);

        // Archive at v1 -> v2
        let (st_a, arch) = call_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/restore-co/master/customers/CUST-RST-1?expected_version=1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_a, StatusCode::OK, "{arch}");
        assert_eq!(arch["data"]["archived"], true);
        assert_eq!(arch["data"]["version"], 2);

        // Stale restore at v1 -> 409 CONFLICT
        let (st_stale, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-co/master/customers/CUST-RST-1/restore",
            &owner_tok,
            Some(&json!({ "expected_version": 1 })),
        )
        .await;
        assert_eq!(st_stale, StatusCode::CONFLICT);

        // Valid restore at v2 -> 200 OK, v3, back in active list
        let (st_r, restored) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/restore-co/master/customers/CUST-RST-1/restore",
            &owner_tok,
            Some(&json!({ "expected_version": 2 })),
        )
        .await;
        assert_eq!(st_r, StatusCode::OK, "{restored}");
        assert_eq!(restored["data"]["restored"], true);
        assert_eq!(restored["data"]["archived"], false);
        assert_eq!(restored["data"]["version"], 3);

        let (st_l, list_val) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/restore-co/master/customers?company=RST1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_l, StatusCode::OK);
        assert!(
            list_val["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == "CUST-RST-1" && item["version"] == 3)
        );
    }

    #[tokio::test]
    async fn item_where_used_traverses_multi_level_boms_with_cycle_protection_and_open_orders() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "cs15-co",
                "company_code": "CS15",
                "legal_name": "CS15 Test Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        for (id, name, kind) in [
            ("RAW-BOLT", "M6 Titanium Bolt", "purchased"),
            ("SUB-MOUNT", "Gimbal Mount Subassembly", "manufactured"),
            ("FG-DRONE", "Recon Drone Rev C", "manufactured"),
        ] {
            let (s, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/cs15-co/master/items",
                &owner_tok,
                Some(&json!({
                    "id": id,
                    "company": "CS15",
                    "sku": id,
                    "name": name,
                    "kind": kind,
                    "base_unit": "ea",
                    "standard_unit_cost_6dp": "10.000000",
                    "default_sell_price": "25.00"
                })),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{r}");
        }

        // Multi-level BOM: RAW-BOLT -> SUB-MOUNT (qty 4) -> FG-DRONE (qty 2), plus cycle FG-DRONE -> RAW-BOLT
        for bom in [
            json!({
                "id": "BOM-SUB-MOUNT",
                "company": "CS15",
                "plant_id": "CS15-01",
                "parent_item_id": "SUB-MOUNT",
                "revision": "B",
                "base_qty": "1",
                "lines": [{ "component_item_id": "RAW-BOLT", "qty_per": "4", "unit": "ea" }]
            }),
            json!({
                "id": "BOM-FG-DRONE",
                "company": "CS15",
                "plant_id": "CS15-01",
                "parent_item_id": "FG-DRONE",
                "revision": "C",
                "base_qty": "1",
                "lines": [{ "component_item_id": "SUB-MOUNT", "qty_per": "2", "unit": "ea" }]
            }),
            json!({
                "id": "BOM-CYCLE-GUARD",
                "company": "CS15",
                "plant_id": "CS15-01",
                "parent_item_id": "RAW-BOLT",
                "revision": "A",
                "base_qty": "1",
                "lines": [{ "component_item_id": "FG-DRONE", "qty_per": "1", "unit": "ea" }]
            }),
        ] {
            let (s, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/cs15-co/master/boms",
                &owner_tok,
                Some(&bom),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{r}");
        }

        // Open WO on SUB-MOUNT + open SO on FG-DRONE
        let (s_wo, r_wo) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/cs15-co/master/work-orders",
            &owner_tok,
            Some(&json!({
                "id": "WO-CS15-1",
                "company": "CS15",
                "plant_id": "CS15-01",
                "item_id": "SUB-MOUNT",
                "revision": "B",
                "qty_ordered": "10",
                "start_date": "2026-06-01",
                "due_date": "2026-06-10",
                "status": "released"
            })),
        )
        .await;
        assert_eq!(s_wo, StatusCode::CREATED, "{r_wo}");

        let (s_so, r_so) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/cs15-co/master/sales-orders",
            &owner_tok,
            Some(&json!({
                "id": "SO-CS15-1",
                "company": "CS15",
                "plant_id": "CS15-01",
                "customer_id": "CUST-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "FG-DRONE",
                    "description": "Recon Drone",
                    "qty_ordered": "5",
                    "unit": "ea",
                    "unit_price": "500.00"
                }]
            })),
        )
        .await;
        assert_eq!(s_so, StatusCode::CREATED, "{r_so}");

        let db = state.open_tenant_for_master("cs15-co").expect("tenant db");
        let res = compute_item_where_used(&db, "CS15", "RAW-BOLT").expect("where-used");
        assert_eq!(res["part_id"], "RAW-BOLT");
        assert_eq!(res["company"], "CS15");
        assert_eq!(res["total_parents"], 2);
        let parents = res["parents"].as_array().expect("parents array");
        let sub = parents
            .iter()
            .find(|p| p["parent_part_id"] == "SUB-MOUNT")
            .expect("direct parent SUB-MOUNT");
        assert_eq!(sub["depth"], 1);
        assert_eq!(sub["qty_per"], "4");
        assert_eq!(sub["parent_rev"], "B");
        assert_eq!(sub["bom_id"], "BOM-SUB-MOUNT");
        assert_eq!(sub["open_work_orders"], 1);
        assert_eq!(sub["open_sales_orders"], 0);

        let fg = parents
            .iter()
            .find(|p| p["parent_part_id"] == "FG-DRONE")
            .expect("grandparent FG-DRONE");
        assert_eq!(fg["depth"], 2);
        assert_eq!(fg["qty_per"], "2");
        assert_eq!(fg["cumulative_qty_per"], "8");
        assert_eq!(fg["parent_rev"], "C");
        assert_eq!(fg["open_work_orders"], 0);
        assert_eq!(fg["open_sales_orders"], 1);
    }

    #[tokio::test]
    async fn sales_rep_can_create_and_update_customer_and_sales_order_commercial_fields() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "sales-rbac-co",
                "company_code": "SR01",
                "legal_name": "Sales RBAC Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let shari = state
            .auth
            .register_user("shari@sales-rbac.local", "Shari Sales", "StrongPass!123")
            .expect("register shari");
        state
            .auth
            .grant_membership(
                &shari.user_id,
                "sales-rbac-co",
                vec![bomcad_erp_core::Role::SalesRep],
                vec![],
                vec![],
            )
            .expect("grant SalesRep membership");
        let sales_tok = state
            .auth
            .mint_api_token(
                &shari.user_id,
                "sales-rbac-co",
                "shari-api",
                vec![bomcad_erp_core::Role::SalesRep],
                vec![],
                vec![],
                None,
            )
            .expect("mint sales token")
            .raw_token;
        let agent_tok = state
            .auth
            .mint_agent_token(&shari.user_id, "sales-rbac-co", "agent-ro", vec![], vec![], None)
            .expect("mint agent token")
            .raw_token;

        // SalesRep creates a Customer with address & contact -> 201 CREATED
        let (st_c, r_c) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-rbac-co/master/customers",
            &sales_tok,
            Some(&json!({
                "id": "CUST-SR-1",
                "company": "SR01",
                "code": "CSR1",
                "name": "Great Plains Hydraulics",
                "email": "orders@gphydraulics.example",
                "shipping_address": {
                    "street": "100 Main St",
                    "city": "Omaha",
                    "state": "NE",
                    "postal_code": "68102",
                    "country_iso2": "US"
                },
                "contacts": [{
                    "id": "CT-1",
                    "name": "Dana Buyer",
                    "email": "dana@gphydraulics.example",
                    "is_primary": true
                }]
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{r_c}");

        // SalesRep updates Customer address & contact -> 200 OK
        let (st_cu, r_cu) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/sales-rbac-co/master/customers/CUST-SR-1",
            &sales_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "CUST-SR-1",
                    "company": "SR01",
                    "code": "CSR1",
                    "name": "Great Plains Hydraulics",
                    "email": "orders@gphydraulics.example",
                    "shipping_address": {
                        "street": "250 Dock Rd",
                        "city": "Lincoln",
                        "state": "NE",
                        "postal_code": "68508",
                        "country_iso2": "US"
                    },
                    "contacts": [{
                        "id": "CT-1",
                        "name": "Dana Buyer",
                        "email": "dana@gphydraulics.example",
                        "phone": "402-555-0144",
                        "is_primary": true
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_cu, StatusCode::OK, "{r_cu}");
        assert_eq!(r_cu["data"]["data"]["shipping_address"]["city"], "Lincoln");

        // SalesRep creates & updates a SalesOrder ship-to address -> 201 / 200
        let (st_so, r_so) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-rbac-co/master/sales-orders",
            &sales_tok,
            Some(&json!({
                "id": "SO-SR-1",
                "company": "SR01",
                "plant_id": "SR01-01",
                "customer_id": "CUST-SR-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "confirmed",
                "lines": [{
                    "line_no": 10,
                    "item_id": "VALVE-1",
                    "description": "Valve",
                    "qty_ordered": "3",
                    "unit": "ea",
                    "unit_price": "200.00"
                }]
            })),
        )
        .await;
        assert_eq!(st_so, StatusCode::CREATED, "{r_so}");

        let (st_sou, r_sou) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/sales-rbac-co/master/sales-orders/SO-SR-1",
            &sales_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "SO-SR-1",
                    "company": "SR01",
                    "plant_id": "SR01-01",
                    "customer_id": "CUST-SR-1",
                    "order_date": "2026-06-01",
                    "currency": "USD",
                    "status": "confirmed",
                    "ship_to": {
                        "street": "900 Warehouse Way",
                        "city": "Des Moines",
                        "state": "IA",
                        "postal_code": "50309",
                        "country_iso2": "US"
                    },
                    "lines": [{
                        "line_no": 10,
                        "item_id": "VALVE-1",
                        "description": "Valve",
                        "qty_ordered": "3",
                        "unit": "ea",
                        "unit_price": "200.00"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_sou, StatusCode::OK, "{r_sou}");
        assert_eq!(r_sou["data"]["data"]["ship_to"]["city"], "Des Moines");

        // SalesRep still forbidden on Item master; Agent still forbidden on Customers/SOs
        let (st_item, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-rbac-co/master/items",
            &sales_tok,
            Some(&json!({
                "id": "IT-DENY",
                "company": "SR01",
                "sku": "IT-DENY",
                "name": "Unauthorized Item",
                "kind": "purchased",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "1.000000",
                "default_sell_price": "2.00"
            })),
        )
        .await;
        assert_eq!(st_item, StatusCode::FORBIDDEN);

        let (st_ag, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-rbac-co/master/customers",
            &agent_tok,
            Some(&json!({
                "id": "CUST-AG",
                "company": "SR01",
                "code": "CAG",
                "name": "Agent Blocked"
            })),
        )
        .await;
        assert_eq!(st_ag, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn sales_rep_cannot_clear_credit_hold_or_sales_order_blocks_via_master_put() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "sales-gov-co",
                "company_code": "SG01",
                "legal_name": "Sales Governance Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        // Admin creates Customer on credit hold and SalesOrder with delivery & credit blocks
        let (st_c, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-gov-co/master/customers",
            &owner_tok,
            Some(&json!({
                "id": "CUST-HOLD-1",
                "company": "SG01",
                "code": "CH1",
                "name": "Past-Due Buyer LLC",
                "credit_limit": "5000.00",
                "credit_hold": true,
                "delivery_block": "01",
                "billing_block": "02"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED);

        let (st_so, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-gov-co/master/sales-orders",
            &owner_tok,
            Some(&json!({
                "id": "SO-BLK-1",
                "company": "SG01",
                "plant_id": "SG01-01",
                "customer_id": "CUST-HOLD-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "confirmed",
                "credit_status": "blocked",
                "delivery_block": "02",
                "billing_block": "Z1",
                "lines": [{
                    "line_no": 10,
                    "item_id": "P-1",
                    "description": "Pump",
                    "qty_ordered": "1",
                    "unit": "ea",
                    "unit_price": "6000.00"
                }]
            })),
        )
        .await;
        assert_eq!(st_so, StatusCode::CREATED);

        let shari = state
            .auth
            .register_user("shari@sales-gov.local", "Shari Sales", "StrongPass!123")
            .expect("register shari");
        state
            .auth
            .grant_membership(
                &shari.user_id,
                "sales-gov-co",
                vec![bomcad_erp_core::Role::SalesRep],
                vec![],
                vec![],
            )
            .expect("grant SalesRep");
        let sales_tok = state
            .auth
            .mint_api_token(
                &shari.user_id,
                "sales-gov-co",
                "shari-gov",
                vec![bomcad_erp_core::Role::SalesRep],
                vec![],
                vec![],
                None,
            )
            .expect("mint sales token")
            .raw_token;

        // SalesRep attempting to set credit_limit on new Customer -> 403 FORBIDDEN
        let (st_new_cl, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/sales-gov-co/master/customers",
            &sales_tok,
            Some(&json!({
                "id": "CUST-CL-BYPASS",
                "company": "SG01",
                "code": "CCLB",
                "name": "Bypass Attempt",
                "credit_limit": "50000.00"
            })),
        )
        .await;
        assert_eq!(st_new_cl, StatusCode::FORBIDDEN);

        // SalesRep attempting to clear credit_hold on Customer -> 403 FORBIDDEN
        let (st_clr_ch, _) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/sales-gov-co/master/customers/CUST-HOLD-1",
            &sales_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "CUST-HOLD-1",
                    "company": "SG01",
                    "code": "CH1",
                    "name": "Past-Due Buyer LLC",
                    "credit_limit": "5000.00",
                    "credit_hold": false,
                    "delivery_block": "01",
                    "billing_block": "02"
                }
            })),
        )
        .await;
        assert_eq!(st_clr_ch, StatusCode::FORBIDDEN);

        // SalesRep attempting to clear delivery_block on SalesOrder -> 403 FORBIDDEN
        let (st_clr_db, _) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/sales-gov-co/master/sales-orders/SO-BLK-1",
            &sales_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "SO-BLK-1",
                    "company": "SG01",
                    "plant_id": "SG01-01",
                    "customer_id": "CUST-HOLD-1",
                    "order_date": "2026-06-01",
                    "currency": "USD",
                    "status": "confirmed",
                    "credit_status": "blocked",
                    "delivery_block": null,
                    "billing_block": "Z1",
                    "lines": [{
                        "line_no": 10,
                        "item_id": "P-1",
                        "description": "Pump",
                        "qty_ordered": "1",
                        "unit": "ea",
                        "unit_price": "6000.00"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_clr_db, StatusCode::FORBIDDEN);

        // SalesRep attempting to flip credit_status -> "released" on SalesOrder -> 403 FORBIDDEN
        let (st_clr_cs, _) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/sales-gov-co/master/sales-orders/SO-BLK-1",
            &sales_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "SO-BLK-1",
                    "company": "SG01",
                    "plant_id": "SG01-01",
                    "customer_id": "CUST-HOLD-1",
                    "order_date": "2026-06-01",
                    "currency": "USD",
                    "status": "confirmed",
                    "credit_status": "released",
                    "delivery_block": "02",
                    "billing_block": "Z1",
                    "lines": [{
                        "line_no": 10,
                        "item_id": "P-1",
                        "description": "Pump",
                        "qty_ordered": "1",
                        "unit": "ea",
                        "unit_price": "6000.00"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_clr_cs, StatusCode::FORBIDDEN);

        // SalesRep editing commercial ship_to while leaving blocks untouched -> 200 OK
        let (st_ok_so, r_ok_so) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/sales-gov-co/master/sales-orders/SO-BLK-1",
            &sales_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "SO-BLK-1",
                    "company": "SG01",
                    "plant_id": "SG01-01",
                    "customer_id": "CUST-HOLD-1",
                    "customer_po": "PO-CUST-99",
                    "order_date": "2026-06-01",
                    "currency": "USD",
                    "status": "confirmed",
                    "credit_status": "blocked",
                    "delivery_block": "02",
                    "billing_block": "Z1",
                    "lines": [{
                        "line_no": 10,
                        "item_id": "P-1",
                        "description": "Pump",
                        "qty_ordered": "1",
                        "unit": "ea",
                        "unit_price": "6000.00"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_ok_so, StatusCode::OK, "{r_ok_so}");
        assert_eq!(r_ok_so["data"]["data"]["customer_po"], "PO-CUST-99");
    }

    #[tokio::test]
    async fn master_create_enforces_mmsta_blocks_for_purchase_orders_and_work_orders() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mmsta-master-co",
                "company_code": "MM02",
                "legal_name": "MMSTA Master Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        for (id, status_code) in [
            ("ITEM-MM01", "01"),
            ("ITEM-MM02", "02"),
            ("ITEM-MM04", "04"),
        ] {
            let (s, r) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/mmsta-master-co/master/items",
                &owner_tok,
                Some(&json!({
                    "id": id,
                    "company": "MM02",
                    "sku": id,
                    "name": id,
                    "kind": "manufactured",
                    "base_unit": "ea",
                    "standard_unit_cost_6dp": "15.000000",
                    "default_sell_price": "35.00",
                    "plant_mrp": {
                        "MM02-01": { "material_status": status_code }
                    }
                })),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{r}");
        }

        // MMSTA=01 blocks PO -> 422 MATERIAL_STATUS_BLOCKED
        let (st_po1, r_po1) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-master-co/master/purchase-orders",
            &owner_tok,
            Some(&json!({
                "id": "PO-MM01-BLK",
                "company": "MM02",
                "plant_id": "MM02-01",
                "vendor_id": "V-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "draft",
                "lines": [{
                    "line_no": 10,
                    "item_id": "ITEM-MM01",
                    "description": "Blocked PO Item",
                    "unit_cost": "15.00",
                    "unit": "ea",
                    "qty_ordered": "10"
                }]
            })),
        )
        .await;
        assert_eq!(st_po1, StatusCode::UNPROCESSABLE_ENTITY, "{r_po1}");
        assert_eq!(r_po1["error"]["code"], "MATERIAL_STATUS_BLOCKED");

        // MMSTA=02 blocks WO -> 422 MATERIAL_STATUS_BLOCKED
        let (st_wo2, r_wo2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-master-co/master/work-orders",
            &owner_tok,
            Some(&json!({
                "id": "WO-MM02-BLK",
                "company": "MM02",
                "plant_id": "MM02-01",
                "item_id": "ITEM-MM02",
                "revision": "A",
                "qty_ordered": "5",
                "start_date": "2026-06-01",
                "due_date": "2026-06-10",
                "status": "planned"
            })),
        )
        .await;
        assert_eq!(st_wo2, StatusCode::UNPROCESSABLE_ENTITY, "{r_wo2}");
        assert_eq!(r_wo2["error"]["code"], "MATERIAL_STATUS_BLOCKED");

        // MMSTA=04 blocks BOTH PO and WO -> 422 MATERIAL_STATUS_BLOCKED
        let (st_po4, r_po4) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-master-co/master/purchase-orders",
            &owner_tok,
            Some(&json!({
                "id": "PO-MM04-BLK",
                "company": "MM02",
                "plant_id": "MM02-01",
                "vendor_id": "V-1",
                "order_date": "2026-06-01",
                "currency": "USD",
                "status": "draft",
                "lines": [{
                    "line_no": 10,
                    "item_id": "ITEM-MM04",
                    "description": "All-Blocked Item",
                    "unit_cost": "15.00",
                    "unit": "ea",
                    "qty_ordered": "10"
                }]
            })),
        )
        .await;
        assert_eq!(st_po4, StatusCode::UNPROCESSABLE_ENTITY, "{r_po4}");
        assert_eq!(r_po4["error"]["code"], "MATERIAL_STATUS_BLOCKED");

        let (st_wo4, r_wo4) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mmsta-master-co/master/work-orders",
            &owner_tok,
            Some(&json!({
                "id": "WO-MM04-BLK",
                "company": "MM02",
                "plant_id": "MM02-01",
                "item_id": "ITEM-MM04",
                "revision": "A",
                "qty_ordered": "5",
                "start_date": "2026-06-01",
                "due_date": "2026-06-10",
                "status": "planned"
            })),
        )
        .await;
        assert_eq!(st_wo4, StatusCode::UNPROCESSABLE_ENTITY, "{r_wo4}");
        assert_eq!(r_wo4["error"]["code"], "MATERIAL_STATUS_BLOCKED");
    }

    #[tokio::test]
    async fn mm02_all_24_plant_mrp_settings_fields_round_trip_via_master_items() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "mm02-rt-co",
                "company_code": "MR02",
                "legal_name": "MM02 Round Trip Co"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let (st_c, r_c) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mm02-rt-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "VALVE-MM02",
                "company": "MR02",
                "sku": "VALVE-MM02",
                "name": "High-Pressure Control Valve",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "125.000000",
                "default_sell_price": "285.00"
            })),
        )
        .await;
        assert_eq!(st_c, StatusCode::CREATED, "{r_c}");

        let full_mrp_settings = json!({
            "mrp_type": "PD",
            "mrp_controller": "M01",
            "planning_strategy": "40",
            "lot_sizing": "HB",
            "fixed_lot_size": "50",
            "min_lot_size": "10",
            "max_lot_size": "500",
            "max_stock_level": "1000",
            "reorder_point": "25",
            "rounding_value": "5",
            "planning_calendar": "6DAY",
            "safety_stock": "15",
            "safety_time_days": 2,
            "gr_processing_days": 1,
            "planning_time_fence_days": 14,
            "lead_time_days": 12,
            "assembly_scrap_pct": "2.5",
            "special_procurement": "none",
            "source_plant": "MR02-02",
            "discontinuation_date": "2027-12-31",
            "followup_item_id": "VALVE-MM03",
            "approved_substitutes": ["VALVE-ALT-1"],
            "preferred_vendor_id": "V-STEEL-1",
            "purchasing_group": "PG1",
            "procurement_type": "X",
            "material_status": "00",
            "in_house_production_days": 6,
            "planned_delivery_days": 19,
            "consumption_mode": "2",
            "bwd_consumption_days": 15,
            "fwd_consumption_days": 30,
            "availability_check": "02",
            "individual_collective": "1",
            "require_mtr_cert": true,
            "bom_selection_method": "2"
        });

        let (st_u, r_u) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/mm02-rt-co/master/items/VALVE-MM02",
            &owner_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "VALVE-MM02",
                    "company": "MR02",
                    "sku": "VALVE-MM02",
                    "name": "High-Pressure Control Valve",
                    "kind": "manufactured",
                    "base_unit": "ea",
                    "standard_unit_cost_6dp": "125.000000",
                    "default_sell_price": "285.00",
                    "plant_mrp": {
                        "MR02-01": full_mrp_settings
                    }
                }
            })),
        )
        .await;
        assert_eq!(st_u, StatusCode::OK, "{r_u}");

        let (st_g, r_g) = call_json(
            &app,
            Method::GET,
            "/api/v2/tenants/mm02-rt-co/master/items/VALVE-MM02",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_g, StatusCode::OK, "{r_g}");
        let pm = &r_g["data"]["data"]["plant_mrp"]["MR02-01"];
        assert_eq!(pm["mrp_type"], "PD");
        assert_eq!(pm["mrp_controller"], "M01");
        assert_eq!(pm["planning_strategy"], "40");
        assert_eq!(pm["lot_sizing"], "HB");
        assert_eq!(pm["fixed_lot_size"], "50");
        assert_eq!(pm["min_lot_size"], "10");
        assert_eq!(pm["max_lot_size"], "500");
        assert_eq!(pm["max_stock_level"], "1000");
        assert_eq!(pm["reorder_point"], "25");
        assert_eq!(pm["rounding_value"], "5");
        assert_eq!(pm["planning_calendar"], "6DAY");
        assert_eq!(pm["safety_stock"], "15");
        assert_eq!(pm["safety_time_days"], 2);
        assert_eq!(pm["gr_processing_days"], 1);
        assert_eq!(pm["planning_time_fence_days"], 14);
        assert_eq!(pm["lead_time_days"], 12);
        assert_eq!(pm["assembly_scrap_pct"], "2.5");
        assert_eq!(pm["special_procurement"], "none");
        assert_eq!(pm["source_plant"], "MR02-02");
        assert_eq!(pm["discontinuation_date"], "2027-12-31");
        assert_eq!(pm["followup_item_id"], "VALVE-MM03");
        assert_eq!(pm["approved_substitutes"][0], "VALVE-ALT-1");
        assert_eq!(pm["preferred_vendor_id"], "V-STEEL-1");
        assert_eq!(pm["purchasing_group"], "PG1");
        assert_eq!(pm["procurement_type"], "X");
        assert_eq!(pm["material_status"], "00");
        assert_eq!(pm["in_house_production_days"], 6);
        assert_eq!(pm["planned_delivery_days"], 19);
        assert_eq!(pm["consumption_mode"], "2");
        assert_eq!(pm["bwd_consumption_days"], 15);
        assert_eq!(pm["fwd_consumption_days"], 30);
        assert_eq!(pm["availability_check"], "02");
        assert_eq!(pm["individual_collective"], "1");
        assert_eq!(pm["require_mtr_cert"], true);
        assert_eq!(pm["bom_selection_method"], "2");
    }

    #[tokio::test]
    async fn released_bom_and_routing_reject_in_place_put_while_draft_revisions_allow_edit() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "bom-guard-co",
                "company_code": "BG01",
                "legal_name": "BOM Guard Co"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let (st_item, r_item) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/bom-guard-co/master/items",
            &owner_tok,
            Some(&json!({
                "id": "VALVE-CTRL-1",
                "company": "BG01",
                "sku": "VALVE-CTRL-1",
                "name": "Controlled Assembly",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "100.000000",
                "default_sell_price": "250.00",
                "revision": "A"
            })),
        )
        .await;
        assert_eq!(st_item, StatusCode::CREATED, "{r_item}");

        let bom_line = json!({
            "component_item_id": "BOLT-M6",
            "qty_per": "4",
            "unit": "ea",
            "component_scrap_pct": "0"
        });
        let rtg_op = json!({
            "op_seq": 10,
            "name": "CNC Mill",
            "work_center_id": "WC-CNC-01",
            "setup_minutes": "20",
            "run_minutes_per_unit": "8"
        });

        // Create Released (Rev A) and Draft BOMs and Routings.
        for (bom_id, rev) in [("BOM-VALVE-A", "A"), ("BOM-VALVE-DRAFT", "DRAFT")] {
            let (st, res) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/bom-guard-co/master/boms",
                &owner_tok,
                Some(&json!({
                    "id": bom_id,
                    "company": "BG01",
                    "plant_id": "BG01-01",
                    "parent_item_id": "VALVE-CTRL-1",
                    "revision": rev,
                    "base_qty": "1",
                    "lines": [bom_line.clone()]
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{res}");
        }

        for (rtg_id, rev) in [("RTG-VALVE-A", "A"), ("RTG-VALVE-DRAFT", "DRAFT")] {
            let (st, res) = call_json(
                &app,
                Method::POST,
                "/api/v2/tenants/bom-guard-co/master/routings",
                &owner_tok,
                Some(&json!({
                    "id": rtg_id,
                    "company": "BG01",
                    "plant_id": "BG01-01",
                    "item_id": "VALVE-CTRL-1",
                    "revision": rev,
                    "ops": [rtg_op.clone()]
                })),
            )
            .await;
            assert_eq!(st, StatusCode::CREATED, "{res}");
        }

        // Direct PUT on Released Rev A BOM and Routing returns 409 Conflict.
        let (st_bom_rel, r_bom_rel) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/bom-guard-co/master/boms/BOM-VALVE-A",
            &owner_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "BOM-VALVE-A",
                    "company": "BG01",
                    "plant_id": "BG01-01",
                    "parent_item_id": "VALVE-CTRL-1",
                    "revision": "A",
                    "base_qty": "1",
                    "lines": [{
                        "component_item_id": "BOLT-M6",
                        "qty_per": "8",
                        "unit": "ea",
                        "component_scrap_pct": "0"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_bom_rel, StatusCode::CONFLICT, "{r_bom_rel}");

        let (st_rtg_rel, r_rtg_rel) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/bom-guard-co/master/routings/RTG-VALVE-A",
            &owner_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "RTG-VALVE-A",
                    "company": "BG01",
                    "plant_id": "BG01-01",
                    "item_id": "VALVE-CTRL-1",
                    "revision": "A",
                    "ops": [{
                        "op_seq": 10,
                        "name": "CNC Mill Revised",
                        "work_center_id": "WC-CNC-01",
                        "setup_minutes": "25",
                        "run_minutes_per_unit": "9"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_rtg_rel, StatusCode::CONFLICT, "{r_rtg_rel}");

        // Direct PUT on Draft BOM and Routing succeeds with 200 OK.
        let (st_bom_dr, r_bom_dr) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/bom-guard-co/master/boms/BOM-VALVE-DRAFT",
            &owner_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "BOM-VALVE-DRAFT",
                    "company": "BG01",
                    "plant_id": "BG01-01",
                    "parent_item_id": "VALVE-CTRL-1",
                    "revision": "DRAFT",
                    "base_qty": "1",
                    "lines": [{
                        "component_item_id": "BOLT-M6",
                        "qty_per": "6",
                        "unit": "ea",
                        "component_scrap_pct": "0"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_bom_dr, StatusCode::OK, "{r_bom_dr}");
        assert_eq!(r_bom_dr["data"]["version"], 2);

        let (st_rtg_dr, r_rtg_dr) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/bom-guard-co/master/routings/RTG-VALVE-DRAFT",
            &owner_tok,
            Some(&json!({
                "expected_version": 1,
                "data": {
                    "id": "RTG-VALVE-DRAFT",
                    "company": "BG01",
                    "plant_id": "BG01-01",
                    "item_id": "VALVE-CTRL-1",
                    "revision": "DRAFT",
                    "ops": [{
                        "op_seq": 10,
                        "name": "CNC Mill Draft Updated",
                        "work_center_id": "WC-CNC-01",
                        "setup_minutes": "15",
                        "run_minutes_per_unit": "7"
                    }]
                }
            })),
        )
        .await;
        assert_eq!(st_rtg_dr, StatusCode::OK, "{r_rtg_dr}");
        assert_eq!(r_rtg_dr["data"]["version"], 2);
    }

    #[tokio::test]
    async fn planner_item_update_allows_planning_fields_and_blocks_engineering_or_valuation_fields() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("v2 state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "planner-mm02-co",
                "company_code": "PM01",
                "legal_name": "Planner MM02 Guard Co"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let (st_tok, r_tok) = call_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_tok,
            Some(&json!({
                "name": "planner-mm02",
                "tenant_slug": "planner-mm02-co",
                "is_agent": false,
                "roles": ["planner"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
        let planner_tok = r_tok["data"]["token"].as_str().unwrap().to_string();

        let base_item = json!({
            "id": "PART-MM02-1",
            "company": "PM01",
            "sku": "PART-MM02-1",
            "name": "Precision Housing",
            "description": "CNC machined 6061-T6 precision housing",
            "kind": "manufactured",
            "base_unit": "ea",
            "standard_unit_cost_6dp": "125.500000",
            "default_sell_price": "290.00",
            "revenue_account": "4000",
            "cogs_account": "5000",
            "inventory_account": "1320",
            "valuation_method": "standard",
            "revision": "B",
            "cad_part_id": "CAD-HSG-01",
            "cad_file": "housing.step",
            "cad_digest": "sha256:abc123",
            "procurement_type": "E",
            "purchasing_group": "PG1",
            "material_status": "00",
            "min_remaining_shelf_life_days": 30,
            "total_shelf_life_days": 180,
            "plant_mrp": {
                "P100": {
                    "mrp_type": "PD",
                    "safety_stock": "10",
                    "lead_time_days": 5
                }
            }
        });

        let (st_create, r_create) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-mm02-co/master/items",
            &owner_tok,
            Some(&base_item),
        )
        .await;
        assert_eq!(st_create, StatusCode::CREATED, "{r_create}");

        // Planner updates planning fields while keeping engineering and valuation fields unchanged.
        let mut planning_update = base_item.clone();
        planning_update["procurement_type"] = json!("X");
        planning_update["purchasing_group"] = json!("PG2");
        planning_update["material_status"] = json!("01");
        planning_update["min_remaining_shelf_life_days"] = json!(45);
        planning_update["total_shelf_life_days"] = json!(365);
        planning_update["plant_mrp"]["P100"]["safety_stock"] = json!("25");

        let (st_ok, r_ok) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/planner-mm02-co/master/items/PART-MM02-1",
            &planner_tok,
            Some(&json!({
                "expected_version": 1,
                "data": planning_update
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{r_ok}");
        assert_eq!(r_ok["data"]["version"], 2);
        assert_eq!(r_ok["data"]["data"]["procurement_type"], "X");
        assert_eq!(r_ok["data"]["data"]["plant_mrp"]["P100"]["safety_stock"], "25");

        // Planner edits to identity, engineering, or valuation fields return 403 Forbidden.
        let forbidden_mutations = [
            ("name", json!("Renamed Housing")),
            ("description", json!("Altered engineering description")),
            ("sku", json!("PART-MM02-ALT")),
            ("revision", json!("C")),
            ("standard_unit_cost_6dp", json!("150.000000")),
            ("default_sell_price", json!("350.00")),
            ("revenue_account", json!("4100")),
            ("cogs_account", json!("5100")),
            ("inventory_account", json!("1310")),
            ("valuation_method", json!("fifo")),
            ("kind", json!("purchased")),
            ("base_unit", json!("kg")),
            ("cad_file", json!("housing_rev_c.step")),
            ("cad_digest", json!("sha256:def456")),
            ("cad_part_id", json!("CAD-HSG-02")),
        ];
        for (field, new_val) in forbidden_mutations {
            let mut mutated = planning_update.clone();
            mutated[field] = new_val;
            let (st_forb, r_forb) = call_json(
                &app,
                Method::PUT,
                "/api/v2/tenants/planner-mm02-co/master/items/PART-MM02-1",
                &planner_tok,
                Some(&json!({
                    "expected_version": 2,
                    "data": mutated
                })),
            )
            .await;
            assert_eq!(
                st_forb,
                StatusCode::FORBIDDEN,
                "expected 403 when planner mutates '{field}': {r_forb}"
            );
        }

        // Admin/Engineer may still update identity, engineering, and valuation fields.
        let mut admin_update = planning_update.clone();
        admin_update["name"] = json!("Precision Housing Rev C");
        admin_update["description"] = json!("Updated engineering specification");
        admin_update["sku"] = json!("PART-MM02-1C");
        admin_update["revision"] = json!("C");
        admin_update["standard_unit_cost_6dp"] = json!("140.000000");
        let (st_adm, r_adm) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/planner-mm02-co/master/items/PART-MM02-1",
            &owner_tok,
            Some(&json!({
                "expected_version": 2,
                "data": admin_update
            })),
        )
        .await;
        assert_eq!(st_adm, StatusCode::OK, "{r_adm}");
        assert_eq!(r_adm["data"]["data"]["name"], "Precision Housing Rev C");
        assert_eq!(r_adm["data"]["data"]["sku"], "PART-MM02-1C");
        assert_eq!(r_adm["data"]["data"]["revision"], "C");
        assert_eq!(r_adm["data"]["data"]["standard_unit_cost_6dp"], "140.000000");
    }

    #[tokio::test]
    async fn master_work_order_put_and_archive_enforce_wip_integrity() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open state"));
        let owner_tok = state.loopback_token().expect("loopback token").to_string();
        let app = v2_router(Arc::clone(&state));

        let (st_t, r_t) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_tok,
            Some(&json!({
                "slug": "wo-master-wip-co",
                "company_code": "WM01",
                "legal_name": "Work Order WIP Guard Co"
            })),
        )
        .await;
        assert_eq!(st_t, StatusCode::CREATED, "{r_t}");

        let active_wo = json!({
            "id": "WO-ACTIVE-WIP",
            "company": "WM01",
            "plant_id": "WM01-01",
            "item_id": "ASSY-100",
            "revision": "A",
            "qty_ordered": "10",
            "qty_completed": "4",
            "start_date": "2026-06-01",
            "due_date": "2026-06-15",
            "status": "in_progress",
            "actual_material_cost": "250.00",
            "actual_labor_cost": "120.00",
            "actual_overhead_cost": "45.00",
            "actual_outside_cost": "0",
            "actual_scrap_cost": "10.00",
            "priority": "normal",
            "is_rush": false,
            "components": [
                {
                    "part_id": "COMP-1",
                    "description": "Machined Body",
                    "qty_required": "20",
                    "qty_issued": "8",
                    "unit": "ea"
                },
                {
                    "part_id": "COMP-2",
                    "description": "O-Ring Seal",
                    "qty_required": "10",
                    "qty_issued": "0",
                    "unit": "ea"
                }
            ]
        });
        let (st_c1, r_c1) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders",
            &owner_tok,
            Some(&active_wo),
        )
        .await;
        assert_eq!(st_c1, StatusCode::CREATED, "{r_c1}");

        let closed_wo = json!({
            "id": "WO-CLOSED-WIP",
            "company": "WM01",
            "plant_id": "WM01-01",
            "item_id": "ASSY-100",
            "revision": "A",
            "qty_ordered": "10",
            "qty_completed": "10",
            "start_date": "2026-05-01",
            "due_date": "2026-05-15",
            "status": "closed"
        });
        let (st_c2, r_c2) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders",
            &owner_tok,
            Some(&closed_wo),
        )
        .await;
        assert_eq!(st_c2, StatusCode::CREATED, "{r_c2}");

        let released_wo = json!({
            "id": "WO-REL-ONLY",
            "company": "WM01",
            "plant_id": "WM01-01",
            "item_id": "ASSY-100",
            "revision": "A",
            "qty_ordered": "5",
            "qty_completed": "0",
            "start_date": "2026-06-05",
            "due_date": "2026-06-20",
            "status": "released"
        });
        let (st_c3, r_c3) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders",
            &owner_tok,
            Some(&released_wo),
        )
        .await;
        assert_eq!(st_c3, StatusCode::CREATED, "{r_c3}");

        let planned_wo = json!({
            "id": "WO-CLEAN-ARC",
            "company": "WM01",
            "plant_id": "WM01-01",
            "item_id": "ASSY-100",
            "revision": "A",
            "qty_ordered": "5",
            "qty_completed": "0",
            "start_date": "2026-06-05",
            "due_date": "2026-06-20",
            "status": "planned"
        });
        let (st_c4, r_c4) = call_json(
            &app,
            Method::POST,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders",
            &owner_tok,
            Some(&planned_wo),
        )
        .await;
        assert_eq!(st_c4, StatusCode::CREATED, "{r_c4}");

        // 1. Reopening a Closed work order via Master PUT -> 409 Conflict.
        let mut reopen = closed_wo.clone();
        reopen["status"] = json!("in_progress");
        let (st_reopen, r_reopen) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-CLOSED-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": reopen })),
        )
        .await;
        assert_eq!(st_reopen, StatusCode::CONFLICT, "{r_reopen}");

        // 2. Reducing qty_ordered below qty_completed (4) -> 409; qty_ordered <= 0 -> 422.
        let mut low_qty = active_wo.clone();
        low_qty["qty_ordered"] = json!("3");
        let (st_lq, r_lq) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": low_qty })),
        )
        .await;
        assert_eq!(st_lq, StatusCode::CONFLICT, "{r_lq}");

        let mut zero_qty = active_wo.clone();
        zero_qty["qty_ordered"] = json!("0");
        let (st_zq, r_zq) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": zero_qty })),
        )
        .await;
        assert_eq!(st_zq, StatusCode::UNPROCESSABLE_ENTITY, "{r_zq}");

        // 3. Direct mutation of component qty_issued -> 409.
        let mut mut_iss = active_wo.clone();
        mut_iss["components"][0]["qty_issued"] = json!("0");
        let (st_mi, r_mi) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": mut_iss })),
        )
        .await;
        assert_eq!(st_mi, StatusCode::CONFLICT, "{r_mi}");

        // 4. Deleting an issued component -> 409.
        let mut del_iss = active_wo.clone();
        del_iss["components"] = json!([active_wo["components"][1].clone()]);
        let (st_di, r_di) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": del_iss })),
        )
        .await;
        assert_eq!(st_di, StatusCode::CONFLICT, "{r_di}");

        // 5. Reducing component qty_required below qty_issued (8) -> 409.
        let mut low_req = active_wo.clone();
        low_req["components"][0]["qty_required"] = json!("5");
        let (st_lr, r_lr) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": low_req })),
        )
        .await;
        assert_eq!(st_lr, StatusCode::CONFLICT, "{r_lr}");

        // 6. Zeroing or reducing actual WIP costs -> 409.
        for (field, reduced) in [
            ("actual_material_cost", "0"),
            ("actual_labor_cost", "50.00"),
            ("actual_overhead_cost", "0"),
            ("actual_scrap_cost", "0"),
        ] {
            let mut cut_cost = active_wo.clone();
            cut_cost[field] = json!(reduced);
            let (st_cc, r_cc) = call_json(
                &app,
                Method::PUT,
                "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
                &owner_tok,
                Some(&json!({ "expected_version": 1, "data": cut_cost })),
            )
            .await;
            assert_eq!(
                st_cc,
                StatusCode::CONFLICT,
                "reducing '{field}' should return 409: {r_cc}"
            );
        }

        // 7. Non-destructive metadata update (priority + due_date) succeeds cleanly.
        let mut safe_upd = active_wo.clone();
        safe_upd["priority"] = json!("rush");
        safe_upd["is_rush"] = json!(true);
        safe_upd["due_date"] = json!("2026-06-18");
        let (st_ok, r_ok) = call_json(
            &app,
            Method::PUT,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP",
            &owner_tok,
            Some(&json!({ "expected_version": 1, "data": safe_upd })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{r_ok}");
        assert_eq!(r_ok["data"]["version"], 2);

        // 8. Archiving active / WIP / Released work orders returns 409; clean Planned archives cleanly.
        let (st_arc_wip, r_arc_wip) = call_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-ACTIVE-WIP?expected_version=2",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_arc_wip, StatusCode::CONFLICT, "{r_arc_wip}");

        let (st_arc_rel, r_arc_rel) = call_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-REL-ONLY?expected_version=1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_arc_rel, StatusCode::CONFLICT, "{r_arc_rel}");

        let (st_arc_ok, r_arc_ok) = call_json(
            &app,
            Method::DELETE,
            "/api/v2/tenants/wo-master-wip-co/master/work-orders/WO-CLEAN-ARC?expected_version=1",
            &owner_tok,
            None,
        )
        .await;
        assert_eq!(st_arc_ok, StatusCode::OK, "{r_arc_ok}");
        assert_eq!(r_arc_ok["data"]["archived"], true);
    }
}
