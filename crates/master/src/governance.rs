use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Actor, Authorizer, CompanyCode, ErpError, PartId, Permission, Role};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rusqlite::Connection;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use thiserror::Error;

use crate::schema::has_master_schema;
use crate::store::{ListQuery, MasterStore};
use crate::types::{
    BomRecord, CustomerRecord, EntityKind, ItemRecord, MasterEntity, PurchaseOrderRecord,
    PurchaseOrderStatus, RoutingRecord, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus,
    WorkOrderRecord, WorkOrderStatus,
};

/// Live shop-floor WIP state projected from the operations engine for master-data integrity checks.
#[derive(Debug, Clone, Default)]
pub struct LiveWorkOrderWipSnapshot {
    pub is_terminal: bool,
    pub is_active: bool,
    pub completed_qty: Decimal,
    pub issued_by_part: BTreeMap<PartId, Decimal>,
    pub has_wip_cost: bool,
}

/// Callback resolving live operations WIP state for a work order in a given company.
pub type WorkOrderWipLookup<'a> = &'a dyn Fn(&CompanyCode, &str) -> Option<LiveWorkOrderWipSnapshot>;

/// Domain error returned by [`crate::MasterEngine`] operations.
#[derive(Debug, Error)]
pub enum MasterError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Validation(String),
    #[error("{message}")]
    Conflict { message: String, details: Value },
    #[error("{message}")]
    ReleasedRevisionConflict { message: String, details: Value },
    #[error("{message}")]
    MaterialStatusBlocked { message: String, details: Value },
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type MasterResult<T> = Result<T, MasterError>;

/// Mutation kind evaluated against master-data RBAC and governance policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterWriteAction {
    Create,
    Update,
    Archive,
    Restore,
}

/// Finance and organizational master permissions.
pub const FINANCE_MASTER_PERMS: &[Permission] = &[
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
    Permission::ManageMasterData,
];

/// Union of all human write permissions that can modify at least one master entity kind.
pub const MASTER_ANY_WRITE_PERMS: &[Permission] = &[
    Permission::ManageMasterData,
    Permission::ManageFinanceMaster,
    Permission::PostJournal,
    Permission::EditEngineeringMaster,
    Permission::EditPlanningParams,
    Permission::ReleaseProduction,
    Permission::PostStock,
    Permission::ManageProcurementMaster,
    Permission::ApprovePo,
    Permission::WriteSales,
    Permission::PostInvoice,
    Permission::ApproveEco,
    Permission::ManageQuality,
];

/// Maps all 21 REST path slugs to [`EntityKind`].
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

/// Returns the permitted write permissions for one master entity kind and mutation action.
pub fn permissions_for_master_kind(
    kind: EntityKind,
    action: MasterWriteAction,
) -> &'static [Permission] {
    match kind {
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
        EntityKind::WarehouseBin => &[
            Permission::PostStock,
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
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
        EntityKind::Company
        | EntityKind::Plant
        | EntityKind::FixedAsset
        | EntityKind::Loan
        | EntityKind::TaxProfile
        | EntityKind::RecurringSchedule
        | EntityKind::BankConnection => FINANCE_MASTER_PERMS,
    }
}

/// Returns the permitted write permissions for allocating a document sequence under `prefix`.
pub fn permissions_for_sequence_prefix(prefix: &str) -> &'static [Permission] {
    match prefix.trim().to_ascii_uppercase().as_str() {
        "SO" | "QT" | "QTE" | "QUOTE" | "EST" | "CUST" | "CUS" | "INV" | "CR" | "CN" | "RMA" => &[
            Permission::WriteSales,
            Permission::PostInvoice,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        "PO" | "PR" | "REQ" | "VEND" | "VEN" | "RFQ" => &[
            Permission::ManageProcurementMaster,
            Permission::ApprovePo,
            Permission::EditPlanningParams,
            Permission::ManageFinanceMaster,
            Permission::ManageMasterData,
        ],
        "ITEM" | "PART" | "PN" | "SKU" | "BOM" | "RTG" | "ROUT" | "ECO" | "ECN" | "DWG" => &[
            Permission::EditEngineeringMaster,
            Permission::ApproveEco,
            Permission::ManageMasterData,
        ],
        "WO" | "PLO" | "PO-PLAN" | "WC" | "MO" | "JOB" => &[
            Permission::EditPlanningParams,
            Permission::ReleaseProduction,
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        "GR" | "GI" | "SHP" | "SHIP" | "DEL" | "BIN" | "LOT" | "SER" | "PICK" | "WAVE" | "REM" => &[
            Permission::PostStock,
            Permission::EditPlanningParams,
            Permission::ManageMasterData,
        ],
        "NCR" | "CAPA" | "INSP" | "FAI" | "COC" | "GAUGE" | "CAL" | "QPLAN" => &[
            Permission::ManageQuality,
            Permission::EditEngineeringMaster,
            Permission::ManageMasterData,
        ],
        "JE" | "JRN" | "BILL" | "CHK" | "PAY" | "PMT" | "FA" | "ASSET" | "LOAN" | "TAX" => {
            FINANCE_MASTER_PERMS
        }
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

pub(crate) fn is_agent_actor(actor: &Actor) -> bool {
    !actor.roles.is_empty() && actor.roles.iter().all(|r| *r == Role::Agent)
}

pub(crate) fn require_human_with_any_permission(
    actor: &Actor,
    perms: &[Permission],
) -> MasterResult<()> {
    if is_agent_actor(actor) {
        return Err(MasterError::Forbidden(
            "agent tokens are read-only on master data mutations".into(),
        ));
    }
    if perms.iter().any(|p| actor.has_permission(*p)) {
        return Ok(());
    }
    let joined = perms
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" or ");
    Err(MasterError::Forbidden(format!(
        "insufficient permission: {joined}"
    )))
}

pub(crate) fn authorize_any_for_company(
    actor: &Actor,
    company: &CompanyCode,
    perms: &[Permission],
) -> MasterResult<()> {
    if is_agent_actor(actor) {
        let joined = perms
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("|");
        return Err(MasterError::Erp(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: joined,
            company: company.to_string(),
        }));
    }
    Authorizer::check_any(actor, perms, company, None)?;
    Ok(())
}

pub(crate) fn authorize_read_for_company(actor: &Actor, company: &CompanyCode) -> MasterResult<()> {
    Authorizer::check(actor, Permission::ReadAll, company, None)?;
    Ok(())
}

fn has_finance_or_admin_control(actor: &Actor) -> bool {
    !is_agent_actor(actor)
        && (actor.has_permission(Permission::PostJournal)
            || actor.has_permission(Permission::ManageFinanceMaster)
            || actor.has_permission(Permission::Admin))
}

fn has_procurement_po_issue_control(actor: &Actor) -> bool {
    !is_agent_actor(actor)
        && (actor.has_permission(Permission::ApprovePo)
            || actor.has_permission(Permission::ManageProcurementMaster)
            || actor.has_permission(Permission::ManageMasterData))
}

fn is_planner_only_item_editor(actor: &Actor) -> bool {
    !is_agent_actor(actor)
        && actor.has_permission(Permission::EditPlanningParams)
        && !actor.has_permission(Permission::EditEngineeringMaster)
        && !actor.has_permission(Permission::ManageFinanceMaster)
        && !actor.has_permission(Permission::ManageMasterData)
        && !actor.has_permission(Permission::Admin)
}

fn norm_opt_control(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn is_non_stock_po_category(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "non_stock" | "n" | "service" | "d")
}

/// Checks whether an item's plant-specific or global material status (`MMSTA`) blocks `action`
/// (`"PO"`, `"WO"`, or `"SO"`).
pub fn check_item_mmsta_block(
    conn: &Connection,
    item_id: &str,
    plant_id: &str,
    action: &str,
) -> MasterResult<()> {
    let trimmed_item = item_id.trim();
    if trimmed_item.is_empty() || !has_master_schema(conn)? {
        return Ok(());
    }
    let Some(stored) = MasterStore::get::<ItemRecord>(conn, trimmed_item)? else {
        return Ok(());
    };
    let item = &stored.data;
    let plant_trim = plant_id.trim();
    let plant_status = if !plant_trim.is_empty() {
        item.plant_mrp
            .get(plant_trim)
            .and_then(|s| s.material_status.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let Some(raw_code) = plant_status.or_else(|| {
        item.material_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) else {
        return Ok(());
    };

    let norm_full = raw_code.trim().to_ascii_lowercase();
    let leading_code = raw_code
        .trim()
        .split(|c: char| c.is_whitespace() || c == '-' || c == '—' || c == ':')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();

    let action_upper = action.trim().to_ascii_uppercase();
    let is_blocked_all =
        leading_code == "04" || norm_full == "blocked" || norm_full == "obsolete";
    let blocked = match action_upper.as_str() {
        "PO" => {
            leading_code == "01"
                || is_blocked_all
                || norm_full.contains("blocked for proc")
                || norm_full.contains("procurement block")
        }
        "WO" => {
            leading_code == "02"
                || is_blocked_all
                || norm_full.contains("blocked for prod")
                || norm_full.contains("production block")
        }
        "SO" => is_blocked_all || norm_full.contains("blocked for sales"),
        _ => false,
    };
    if !blocked {
        return Ok(());
    }

    let display_code = if matches!(leading_code.as_str(), "01" | "02" | "04") {
        leading_code.as_str()
    } else {
        raw_code
    };
    let plant_label = if plant_trim.is_empty() {
        "default plant"
    } else {
        plant_trim
    };
    let message = match (action_upper.as_str(), display_code) {
        ("PO", "01") => format!(
            "Material '{}' at plant '{}' is blocked for purchasing (material status MMSTA 01: Blocked for procurement/warehouse). Clear or update the material status before creating or issuing a purchase order.",
            item.id.as_str(),
            plant_label
        ),
        ("WO", "02") => format!(
            "Material '{}' at plant '{}' is blocked for production (material status MMSTA 02: Blocked for production/task list). Clear or update the material status before creating or releasing a work order.",
            item.id.as_str(),
            plant_label
        ),
        (_, "04") => format!(
            "Material '{}' at plant '{}' is blocked for all purchasing, production, and sales (material status MMSTA 04). Clear or update the material status before proceeding.",
            item.id.as_str(),
            plant_label
        ),
        ("PO", code) => format!(
            "Material '{}' at plant '{}' is blocked for purchasing (material status MMSTA '{}'). Clear or update the material status before creating or issuing a purchase order.",
            item.id.as_str(),
            plant_label,
            code
        ),
        ("WO", code) => format!(
            "Material '{}' at plant '{}' is blocked for production (material status MMSTA '{}'). Clear or update the material status before creating or releasing a work order.",
            item.id.as_str(),
            plant_label,
            code
        ),
        (_, code) => format!(
            "Material '{}' at plant '{}' is blocked for sales (material status MMSTA '{}'). Clear or update the material status before proceeding.",
            item.id.as_str(),
            plant_label,
            code
        ),
    };

    Err(MasterError::MaterialStatusBlocked {
        message,
        details: json!({
            "item_id": item.id.as_str(),
            "plant_id": plant_trim,
            "action": action_upper,
            "material_status": display_code,
            "raw_material_status": raw_code,
        }),
    })
}

/// Checks material status (`MMSTA`) blocks on a [`TenantDb`] reader connection.
pub fn check_item_mmsta_block_db(
    db: &TenantDb,
    item_id: &str,
    plant_id: &str,
    action: &str,
) -> MasterResult<()> {
    db.with_reader(|conn| Ok(check_item_mmsta_block(conn, item_id, plant_id, action)))?
}

fn is_draft_revision_label(rev: &str) -> bool {
    let trimmed = rev.trim();
    if trimmed.is_empty() {
        return true;
    }
    let u = trimmed.to_ascii_uppercase();
    matches!(u.as_str(), "0" | "00" | "DRAFT" | "WIP" | "PRELIM" | "PRELIMINARY")
        || ["DRAFT-", "DRAFT_", "WIP-", "WIP_"].into_iter().any(|p| u.starts_with(p))
        || ["-DRAFT", "_DRAFT", "-WIP", "_WIP"].into_iter().any(|s| u.ends_with(s))
}

fn revision_eq(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let lo = s.trim().to_ascii_lowercase();
        ["rev.", "rev ", "rev-"].into_iter().find_map(|p| lo.strip_prefix(p)).unwrap_or(&lo).trim().to_ascii_uppercase()
    };
    let na = norm(a);
    !na.is_empty() && na == norm(b)
}

fn list_active_by_parent<T: MasterEntity>(db: &TenantDb, company: &CompanyCode, parent_id: &str) -> MasterResult<Vec<T>> {
    db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(Vec::new());
        }
        let q = ListQuery {
            company: Some(company.as_str().to_string()),
            parent_id: Some(parent_id.to_string()),
            include_archived: false,
            limit: Some(1_000),
            ..Default::default()
        };
        Ok(MasterStore::list::<T>(conn, &q)?.items.into_iter().map(|e| e.data).collect())
    })
    .map_err(Into::into)
}

fn released_duplicate_err(kind: &str, label: &str, id: &str, existing_id: &str, part_id: &str, plant_id: &str, rev: &str) -> MasterError {
    MasterError::ReleasedRevisionConflict {
        message: format!("Released {label} '{existing_id}' already exists for part '{part_id}' revision '{rev}' at plant '{plant_id}'; create an ECO or a new Draft revision"),
        details: json!({
            "entity_kind": kind, "id": id, "existing_id": existing_id,
            "part_id": part_id, "plant_id": plant_id, "revision": rev,
        }),
    }
}

pub(crate) fn is_bom_or_routing_released(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &str,
    revision: &str,
    valid_from: Option<chrono::NaiveDate>,
    valid_to: Option<chrono::NaiveDate>,
) -> MasterResult<bool> {
    let rev = revision.trim();
    if is_draft_revision_label(rev) {
        return Ok(false);
    }

    let item_matches_rev = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(false);
        }
        Ok(MasterStore::get::<ItemRecord>(conn, part_id)?
            .filter(|s| s.data.company == *company)
            .and_then(|s| s.data.revision)
            .is_some_and(|r| revision_eq(r.as_str(), rev)))
    })?;
    if item_matches_rev {
        return Ok(true);
    }

    let implemented_ecos = db.list_ecos(company, Some(part_id), Some("implemented"))?;
    if implemented_ecos
        .iter()
        .any(|e| revision_eq(&e.from_rev, rev) || revision_eq(&e.to_rev, rev))
    {
        return Ok(true);
    }

    let part_files = db.list_tenant_files(company, Some(part_id))?;
    if part_files
        .iter()
        .any(|f| f.pdm_state.trim().eq_ignore_ascii_case("released") && f.revision.as_deref().is_some_and(|r| revision_eq(r, rev)))
    {
        return Ok(true);
    }

    let today = Utc::now().date_naive();
    Ok(valid_to.is_some() || valid_from.is_some_and(|d| d <= today))
}

pub(crate) fn validate_master_create_governance(
    db: &TenantDb,
    actor: &Actor,
    kind: EntityKind,
    payload: &Value,
) -> MasterResult<()> {
    match kind {
        EntityKind::Customer if !has_finance_or_admin_control(actor) => {
            if let Ok(c) = serde_json::from_value::<CustomerRecord>(payload.clone())
                && (c.credit_hold
                    || c.credit_limit.is_some()
                    || norm_opt_control(&c.delivery_block).is_some()
                    || norm_opt_control(&c.billing_block).is_some())
            {
                return Err(MasterError::Forbidden(
                    "Finance or Admin permission is required to set customer credit_limit, credit_hold, delivery_block, or billing_block.".into(),
                ));
            }
        }
        EntityKind::SalesOrder => {
            if let Ok(so) = serde_json::from_value::<SalesOrderRecord>(payload.clone()) {
                if so.lines.iter().any(|l| l.service_visit().is_some()) {
                    return Err(MasterError::Validation("Book the service from the saved order.".into()));
                }
                if matches!(
                    so.status,
                    SalesOrderStatus::PartiallyShipped
                        | SalesOrderStatus::Shipped
                        | SalesOrderStatus::Invoiced
                        | SalesOrderStatus::Closed
                        | SalesOrderStatus::Cancelled
                ) {
                    return Err(MasterError::Conflict {
                        message: format!(
                            "Sales order '{}' cannot be created in status '{}'; new sales orders must start in draft, confirmed, or in_production status.",
                            so.id,
                            so.status.as_str(),
                        ),
                        details: json!({
                            "entity_kind": "sales_order",
                            "id": so.id,
                            "requested_status": so.status.as_str(),
                        }),
                    });
                }
                for line in &so.lines {
                    if line.qty_shipped != Decimal::ZERO {
                        return Err(MasterError::Conflict {
                            message: format!(
                                "Sales order '{}' line {} cannot be created with non-zero qty_shipped ({}); post shipments through /sales/orders/{}/ship.",
                                so.id,
                                line.line_no,
                                line.qty_shipped.normalize(),
                                so.id,
                            ),
                            details: json!({
                                "entity_kind": "sales_order",
                                "id": so.id,
                                "line_no": line.line_no,
                                "requested_qty_shipped": line.qty_shipped.normalize().to_string(),
                            }),
                        });
                    }
                }
                if !has_finance_or_admin_control(actor)
                    && (norm_opt_control(&so.credit_status).is_some()
                        || norm_opt_control(&so.delivery_block).is_some()
                        || norm_opt_control(&so.billing_block).is_some())
                {
                    return Err(MasterError::Forbidden(
                        "Finance or Admin permission is required to set sales order credit_status, delivery_block, or billing_block.".into(),
                    ));
                }
            }
        }
        EntityKind::PurchaseOrder => {
            if let Ok(po) = serde_json::from_value::<PurchaseOrderRecord>(payload.clone()) {
                if !has_procurement_po_issue_control(actor) && po.status != PurchaseOrderStatus::Draft
                {
                    return Err(MasterError::Forbidden(
                        "Buyer approval is required to issue a purchase order; planners may only create draft purchase orders.".into(),
                    ));
                }
                for line in &po.lines {
                    if !is_non_stock_po_category(&line.item_category) {
                        check_item_mmsta_block_db(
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
                check_item_mmsta_block_db(db, wo.item_id.as_str(), wo.plant_id.as_str(), "WO")?;
            }
        }
        EntityKind::Bom => {
            if let Ok(bom) = serde_json::from_value::<BomRecord>(payload.clone()) {
                let part = bom.parent_item_id.as_str();
                for cur in list_active_by_parent::<BomRecord>(db, &bom.company, part)? {
                    if cur.plant_id.as_str().trim() == bom.plant_id.as_str().trim()
                        && cur.alt_bom.trim().eq_ignore_ascii_case(bom.alt_bom.trim())
                        && revision_eq(cur.revision.as_str(), bom.revision.as_str())
                        && (is_bom_or_routing_released(db, &cur.company, part, cur.revision.as_str(), cur.valid_from, cur.valid_to)?
                            || is_bom_or_routing_released(db, &bom.company, part, bom.revision.as_str(), bom.valid_from, bom.valid_to)?)
                    {
                        return Err(released_duplicate_err("bom", "BOM", &bom.id, &cur.id, part, bom.plant_id.as_str(), bom.revision.as_str()));
                    }
                }
            }
        }
        EntityKind::Routing => {
            if let Ok(rtg) = serde_json::from_value::<RoutingRecord>(payload.clone()) {
                let part = rtg.item_id.as_str();
                for cur in list_active_by_parent::<RoutingRecord>(db, &rtg.company, part)? {
                    if cur.plant_id.as_str().trim() == rtg.plant_id.as_str().trim()
                        && revision_eq(cur.revision.as_str(), rtg.revision.as_str())
                        && is_bom_or_routing_released(db, &cur.company, part, cur.revision.as_str(), None, None)?
                    {
                        return Err(released_duplicate_err("routing", "Routing", &rtg.id, &cur.id, part, rtg.plant_id.as_str(), rtg.revision.as_str()));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_work_order_wip_update(
    cur: &WorkOrderRecord,
    incoming: &WorkOrderRecord,
    live_ops: Option<&LiveWorkOrderWipSnapshot>,
) -> MasterResult<()> {
    let cur_terminal = matches!(
        cur.status,
        WorkOrderStatus::Completed | WorkOrderStatus::Closed | WorkOrderStatus::Cancelled
    );
    let ops_terminal = live_ops.is_some_and(|op| op.is_terminal);
    let incoming_open = !matches!(
        incoming.status,
        WorkOrderStatus::Completed | WorkOrderStatus::Closed | WorkOrderStatus::Cancelled
    );
    if (cur_terminal && incoming.status != cur.status) || (ops_terminal && incoming_open) {
        return Err(MasterError::Conflict {
            message: format!(
                "Work order '{}' is '{}' and cannot be reopened or changed in status through Master Data. Manage work order lifecycle actions in Work Orders & Shop (COHV).",
                cur.id,
                cur.status.as_str()
            ),
            details: json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "existing_status": cur.status.as_str(),
                "requested_status": incoming.status.as_str(),
            }),
        });
    }

    if incoming.qty_ordered <= Decimal::ZERO {
        return Err(MasterError::Validation(format!(
            "Work order '{}' qty_ordered must be greater than zero. Adjust production quantities in Work Orders & Shop (COHV).",
            cur.id
        )));
    }

    let effective_completed = cur
        .qty_completed
        .max(live_ops.map_or(Decimal::ZERO, |op| op.completed_qty));
    if incoming.qty_ordered < effective_completed {
        return Err(MasterError::Conflict {
            message: format!(
                "Work order '{}' qty_ordered ({}) cannot be reduced below completed quantity ({}). Manage order quantities in Work Orders & Shop (COHV).",
                cur.id,
                incoming.qty_ordered.normalize(),
                effective_completed.normalize(),
            ),
            details: json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "qty_ordered": incoming.qty_ordered.normalize().to_string(),
                "qty_completed": effective_completed.normalize().to_string(),
            }),
        });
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

    let ops_issued_by_part = live_ops.map(|op| &op.issued_by_part);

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

    let mut all_comp_parts: BTreeSet<PartId> = cur_issued_by_part
        .keys()
        .chain(inc_issued_by_part.keys())
        .cloned()
        .collect();
    if let Some(ops_map) = ops_issued_by_part {
        all_comp_parts.extend(ops_map.keys().cloned());
    }

    for part_id in &all_comp_parts {
        let cur_iss = cur_issued_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let ops_iss = ops_issued_by_part
            .and_then(|m| m.get(part_id))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let inc_iss = inc_issued_by_part
            .get(part_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        let effective_issued = cur_iss.max(ops_iss);

        if cur_iss > Decimal::ZERO && !inc_req_by_part.contains_key(part_id) {
            return Err(MasterError::Conflict {
                message: format!(
                    "Component '{}' has {} issued on work order '{}' and cannot be removed via Master Data. Manage kitting and returns in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    cur_iss.normalize(),
                    cur.id,
                ),
                details: json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "qty_issued": cur_iss.normalize().to_string(),
                }),
            });
        }
        if ops_iss > Decimal::ZERO
            && !inc_req_by_part.contains_key(part_id)
            && (cur_req_by_part.contains_key(part_id) || !incoming.components.is_empty())
        {
            return Err(MasterError::Conflict {
                message: format!(
                    "Component '{}' has {} issued in shop-floor WIP on work order '{}' and cannot be removed via Master Data. Manage kitting and returns in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    ops_iss.normalize(),
                    cur.id,
                ),
                details: json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "qty_issued": ops_iss.normalize().to_string(),
                }),
            });
        }
        if inc_iss != cur_iss {
            return Err(MasterError::Conflict {
                message: format!(
                    "Component '{}' qty_issued on work order '{}' cannot be modified directly via Master Data (existing {}, requested {}). Post material issues or returns in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    cur.id,
                    cur_iss.normalize(),
                    inc_iss.normalize(),
                ),
                details: json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "existing_qty_issued": cur_iss.normalize().to_string(),
                    "requested_qty_issued": inc_iss.normalize().to_string(),
                }),
            });
        }
        if let Some(&inc_req) = inc_req_by_part.get(part_id)
            && effective_issued > Decimal::ZERO
            && inc_req < effective_issued
        {
            return Err(MasterError::Conflict {
                message: format!(
                    "Component '{}' qty_required ({}) on work order '{}' cannot be reduced below issued quantity ({}). Manage component requirements in Work Orders & Shop (COHV).",
                    part_id.as_str(),
                    inc_req.normalize(),
                    cur.id,
                    effective_issued.normalize(),
                ),
                details: json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "component_part_id": part_id.as_str(),
                    "qty_required": inc_req.normalize().to_string(),
                    "qty_issued": effective_issued.normalize().to_string(),
                }),
            });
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
            return Err(MasterError::Validation(format!(
                "Work order '{}' {field} cannot be negative.",
                cur.id
            )));
        }
        if cur_val > Decimal::ZERO && inc_val < cur_val {
            return Err(MasterError::Conflict {
                message: format!(
                    "Work order '{}' {field} ({}) cannot be reduced or zeroed via Master Data (requested {}). Post WIP cost adjustments or settlement in Work Orders & Shop (COHV).",
                    cur.id,
                    cur_val.normalize(),
                    inc_val.normalize(),
                ),
                details: json!({
                    "entity_kind": "work_order",
                    "id": cur.id,
                    "field": field,
                    "existing": cur_val.normalize().to_string(),
                    "requested": inc_val.normalize().to_string(),
                }),
            });
        }
    }

    let has_any_issued = cur_issued_by_part.values().any(|q| *q > Decimal::ZERO)
        || ops_issued_by_part
            .is_some_and(|m| m.values().any(|q| *q > Decimal::ZERO));
    let has_any_actual_cost = cur.actual_material_cost != Decimal::ZERO
        || cur.actual_labor_cost != Decimal::ZERO
        || cur.actual_overhead_cost != Decimal::ZERO
        || cur.actual_outside_cost != Decimal::ZERO
        || cur.actual_scrap_cost != Decimal::ZERO
        || live_ops.is_some_and(|op| op.has_wip_cost);
    if incoming.status == WorkOrderStatus::Cancelled
        && cur.status != WorkOrderStatus::Cancelled
        && (effective_completed > Decimal::ZERO || has_any_issued || has_any_actual_cost)
    {
        return Err(MasterError::Conflict {
            message: format!(
                "Work order '{}' has posted WIP or production activity and cannot be cancelled via Master Data. Use Work Orders & Shop (COHV).",
                cur.id
            ),
            details: json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "existing_status": cur.status.as_str(),
                "requested_status": incoming.status.as_str(),
            }),
        });
    }

    Ok(())
}

pub(crate) fn validate_work_order_wip_archive(
    cur: &WorkOrderRecord,
    live_ops: Option<&LiveWorkOrderWipSnapshot>,
) -> MasterResult<()> {
    let mut reasons: Vec<&'static str> = Vec::new();

    if matches!(
        cur.status,
        WorkOrderStatus::Released | WorkOrderStatus::InProgress
    ) || live_ops.is_some_and(|op| op.is_active)
    {
        reasons.push("active_work_order_status");
    }

    if cur.qty_completed > Decimal::ZERO
        || live_ops.is_some_and(|op| op.completed_qty > Decimal::ZERO)
    {
        reasons.push("completed_quantity_posted");
    }

    if cur.components.iter().any(|c| c.qty_issued > Decimal::ZERO)
        || live_ops.is_some_and(|op| op.issued_by_part.values().any(|q| *q > Decimal::ZERO))
    {
        reasons.push("component_material_issued");
    }

    if cur.actual_material_cost != Decimal::ZERO
        || cur.actual_labor_cost != Decimal::ZERO
        || cur.actual_overhead_cost != Decimal::ZERO
        || cur.actual_outside_cost != Decimal::ZERO
        || cur.actual_scrap_cost != Decimal::ZERO
        || live_ops.is_some_and(|op| op.has_wip_cost)
    {
        reasons.push("actual_wip_cost_posted");
    }

    if !reasons.is_empty() {
        return Err(MasterError::Conflict {
            message: format!(
                "Work order '{}' cannot be archived because it has active production or WIP activity ({}). Close or cancel it in Work Orders & Shop (COHV).",
                cur.id,
                reasons.join(", ")
            ),
            details: json!({
                "entity_kind": "work_order",
                "id": cur.id,
                "status": cur.status.as_str(),
                "reasons": reasons,
            }),
        });
    }

    Ok(())
}

pub(crate) fn is_sales_order_terminal(status: SalesOrderStatus) -> bool {
    matches!(
        status,
        SalesOrderStatus::Shipped
            | SalesOrderStatus::Invoiced
            | SalesOrderStatus::Closed
            | SalesOrderStatus::Cancelled
    )
}

pub(crate) fn validate_sales_order_archive(cur: &SalesOrderRecord) -> MasterResult<()> {
    let mut reasons: Vec<&'static str> = Vec::new();
    if matches!(
        cur.status,
        SalesOrderStatus::PartiallyShipped
            | SalesOrderStatus::Shipped
            | SalesOrderStatus::Invoiced
    ) {
        reasons.push("shipped_or_invoiced_status");
    }
    if cur.lines.iter().any(|l| l.qty_shipped > Decimal::ZERO) {
        reasons.push("shipped_quantities_posted");
    }
    if !reasons.is_empty() {
        return Err(MasterError::Conflict {
            message: format!(
                "Sales order '{}' cannot be archived because it has shipped or invoiced activity ({}).",
                cur.id,
                reasons.join(", ")
            ),
            details: json!({
                "entity_kind": "sales_order",
                "id": cur.id,
                "status": cur.status.as_str(),
                "reasons": reasons,
            }),
        });
    }
    if cur.status != SalesOrderStatus::Cancelled
        && let Some(job) = cur.lines.iter().find_map(|l| l.service_visit())
    {
        return Err(MasterError::Validation(format!(
            "Job {job} is linked to this order. Review the visit and cancel any outstanding work before archiving."
        )));
    }
    Ok(())
}

fn validate_sales_order_shipped_lines(
    cur: &SalesOrderRecord,
    incoming: &SalesOrderRecord,
) -> MasterResult<()> {
    let existing_line_nos: BTreeSet<u32> = cur.lines.iter().map(|line| line.line_no).collect();
    let incoming_by_line: BTreeMap<u32, &SalesOrderLineRecord> = incoming
        .lines
        .iter()
        .map(|line| (line.line_no, line))
        .collect();
    for existing_line in &cur.lines {
        if existing_line.qty_shipped <= Decimal::ZERO {
            if let Some(updated_line) = incoming_by_line.get(&existing_line.line_no)
                && updated_line.qty_shipped != existing_line.qty_shipped
            {
                return Err(MasterError::Conflict {
                    message: format!(
                        "Sales order '{}' line {} shipped quantity ({}) cannot be modified directly; post shipments through fulfillment.",
                        cur.id,
                        existing_line.line_no,
                        updated_line.qty_shipped.normalize(),
                    ),
                    details: json!({
                        "entity_kind": "sales_order",
                        "id": cur.id,
                        "line_no": existing_line.line_no,
                        "existing_qty_shipped": existing_line.qty_shipped.normalize().to_string(),
                        "requested_qty_shipped": updated_line.qty_shipped.normalize().to_string(),
                    }),
                });
            }
            continue;
        }
        let Some(updated_line) = incoming_by_line.get(&existing_line.line_no) else {
            return Err(MasterError::Conflict {
                message: format!(
                    "Sales order '{}' line {} ({}) has {} already shipped and cannot be removed.",
                    cur.id,
                    existing_line.line_no,
                    existing_line.item_id.as_str(),
                    existing_line.qty_shipped.normalize(),
                ),
                details: json!({
                    "entity_kind": "sales_order",
                    "id": cur.id,
                    "line_no": existing_line.line_no,
                    "item_id": existing_line.item_id.as_str(),
                    "qty_shipped": existing_line.qty_shipped.normalize().to_string(),
                }),
            });
        };
        if updated_line.item_id != existing_line.item_id {
            return Err(MasterError::Conflict {
                message: format!(
                    "Sales order '{}' line {} has {} of '{}' already shipped; its item cannot be changed to '{}'. Split off the remaining unshipped quantity onto a new line or backorder first.",
                    cur.id,
                    existing_line.line_no,
                    existing_line.qty_shipped.normalize(),
                    existing_line.item_id.as_str(),
                    updated_line.item_id.as_str(),
                ),
                details: json!({
                    "entity_kind": "sales_order",
                    "id": cur.id,
                    "line_no": existing_line.line_no,
                    "existing_item_id": existing_line.item_id.as_str(),
                    "requested_item_id": updated_line.item_id.as_str(),
                    "qty_shipped": existing_line.qty_shipped.normalize().to_string(),
                }),
            });
        }
        if updated_line.qty_ordered < existing_line.qty_shipped {
            return Err(MasterError::Conflict {
                message: format!(
                    "Sales order '{}' line {} ordered quantity ({}) cannot be reduced below the already-shipped quantity ({}).",
                    cur.id,
                    existing_line.line_no,
                    updated_line.qty_ordered.normalize(),
                    existing_line.qty_shipped.normalize(),
                ),
                details: json!({
                    "entity_kind": "sales_order",
                    "id": cur.id,
                    "line_no": existing_line.line_no,
                    "item_id": existing_line.item_id.as_str(),
                    "qty_ordered": updated_line.qty_ordered.normalize().to_string(),
                    "qty_shipped": existing_line.qty_shipped.normalize().to_string(),
                }),
            });
        }
        if updated_line.qty_shipped != existing_line.qty_shipped {
            return Err(MasterError::Conflict {
                message: format!(
                    "Sales order '{}' line {} shipped quantity ({}) cannot be changed to {}; post shipments through fulfillment.",
                    cur.id,
                    existing_line.line_no,
                    existing_line.qty_shipped.normalize(),
                    updated_line.qty_shipped.normalize(),
                ),
                details: json!({
                    "entity_kind": "sales_order",
                    "id": cur.id,
                    "line_no": existing_line.line_no,
                    "existing_qty_shipped": existing_line.qty_shipped.normalize().to_string(),
                    "requested_qty_shipped": updated_line.qty_shipped.normalize().to_string(),
                }),
            });
        }
        if updated_line.unit_price != existing_line.unit_price {
            return Err(MasterError::Conflict {
                message: format!(
                    "Sales order '{}' line {} unit_price ({}) cannot be changed to {} after {} units have already shipped.",
                    cur.id,
                    existing_line.line_no,
                    existing_line.unit_price.normalize(),
                    updated_line.unit_price.normalize(),
                    existing_line.qty_shipped.normalize(),
                ),
                details: json!({
                    "entity_kind": "sales_order",
                    "id": cur.id,
                    "line_no": existing_line.line_no,
                    "existing_unit_price": existing_line.unit_price.normalize().to_string(),
                    "requested_unit_price": updated_line.unit_price.normalize().to_string(),
                    "qty_shipped": existing_line.qty_shipped.normalize().to_string(),
                }),
            });
        }
    }
    for incoming_line in &incoming.lines {
        if !existing_line_nos.contains(&incoming_line.line_no)
            && incoming_line.qty_shipped != Decimal::ZERO
        {
            return Err(MasterError::Conflict {
                message: format!(
                    "Sales order '{}' new line {} cannot be created with non-zero qty_shipped ({}).",
                    cur.id,
                    incoming_line.line_no,
                    incoming_line.qty_shipped.normalize(),
                ),
                details: json!({
                    "entity_kind": "sales_order",
                    "id": cur.id,
                    "line_no": incoming_line.line_no,
                    "requested_qty_shipped": incoming_line.qty_shipped.normalize().to_string(),
                }),
            });
        }
    }
    Ok(())
}

pub(crate) fn validate_master_update_governance(
    db: &TenantDb,
    actor: &Actor,
    kind: EntityKind,
    path_id: &str,
    payload: &Value,
    wip_lookup: Option<WorkOrderWipLookup<'_>>,
) -> MasterResult<()> {
    match kind {
        EntityKind::Item if is_planner_only_item_editor(actor) => {
            if let Ok(incoming) = serde_json::from_value::<ItemRecord>(payload.clone())
                && let Some(existing) = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    MasterStore::get::<ItemRecord>(conn, path_id)
                })?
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
                    return Err(MasterError::Forbidden(format!(
                        "Engineering or Finance permission is required to modify item field(s): {}. Planners may edit planning parameters only.",
                        forbidden_fields.join(", ")
                    )));
                }
            }
        }
        EntityKind::Bom => {
            let existing = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<BomRecord>(conn, path_id)
            })?;
            if let Some(existing) = existing
                && is_bom_or_routing_released(
                    db,
                    &existing.data.company,
                    existing.data.parent_item_id.as_str(),
                    existing.data.revision.as_str(),
                    existing.data.valid_from,
                    existing.data.valid_to,
                )?
            {
                return Err(MasterError::ReleasedRevisionConflict {
                    message: "Released BOM/Routing cannot be edited in place; create an ECO or a new Draft revision".into(),
                    details: json!({
                        "entity_kind": "bom",
                        "id": existing.data.id,
                        "part_id": existing.data.parent_item_id.as_str(),
                        "revision": existing.data.revision.as_str(),
                    }),
                });
            }
        }
        EntityKind::Routing => {
            let existing = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<RoutingRecord>(conn, path_id)
            })?;
            if let Some(existing) = existing
                && is_bom_or_routing_released(
                    db,
                    &existing.data.company,
                    existing.data.item_id.as_str(),
                    existing.data.revision.as_str(),
                    None,
                    None,
                )?
            {
                return Err(MasterError::ReleasedRevisionConflict {
                    message: "Released BOM/Routing cannot be edited in place; create an ECO or a new Draft revision".into(),
                    details: json!({
                        "entity_kind": "routing",
                        "id": existing.data.id,
                        "part_id": existing.data.item_id.as_str(),
                        "revision": existing.data.revision.as_str(),
                    }),
                });
            }
        }
        EntityKind::Customer if !has_finance_or_admin_control(actor) => {
            if let Ok(incoming) = serde_json::from_value::<CustomerRecord>(payload.clone())
                && let Some(existing) = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    MasterStore::get::<CustomerRecord>(conn, path_id)
                })?
            {
                let cur = &existing.data;
                if incoming.credit_limit != cur.credit_limit
                    || incoming.credit_hold != cur.credit_hold
                    || norm_opt_control(&incoming.delivery_block)
                        != norm_opt_control(&cur.delivery_block)
                    || norm_opt_control(&incoming.billing_block)
                        != norm_opt_control(&cur.billing_block)
                {
                    return Err(MasterError::Forbidden(
                        "Finance or Admin permission is required to modify customer credit_limit, credit_hold, delivery_block, or billing_block.".into(),
                    ));
                }
            }
        }
        EntityKind::SalesOrder => {
            if let Some(existing) = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<SalesOrderRecord>(conn, path_id)
            })? {
                let cur = &existing.data;
                authorize_any_for_company(
                    actor,
                    &cur.company,
                    permissions_for_master_kind(kind, MasterWriteAction::Update),
                )?;
                if is_sales_order_terminal(cur.status) {
                    return Err(MasterError::Conflict {
                        message: format!(
                            "Sales order '{}' is in terminal status '{}' and cannot be modified.",
                            cur.id,
                            cur.status.as_str()
                        ),
                        details: json!({
                            "entity_kind": "sales_order",
                            "id": cur.id,
                            "status": cur.status.as_str(),
                        }),
                    });
                }
                if let Ok(incoming) = serde_json::from_value::<SalesOrderRecord>(payload.clone()) {
                    if incoming.status != cur.status
                        && (matches!(
                            incoming.status,
                            SalesOrderStatus::PartiallyShipped
                                | SalesOrderStatus::Shipped
                                | SalesOrderStatus::Invoiced
                                | SalesOrderStatus::Closed
                                | SalesOrderStatus::Cancelled
                        ) || cur.status == SalesOrderStatus::PartiallyShipped)
                    {
                        return Err(MasterError::Conflict {
                            message: format!(
                                "Sales order '{}' cannot transition from '{}' to '{}' via Master Data; execution and terminal status transitions must go through /sales/orders/{}/ship, /cancel, or invoicing workflows.",
                                cur.id,
                                cur.status.as_str(),
                                incoming.status.as_str(),
                                cur.id,
                            ),
                            details: json!({
                                "entity_kind": "sales_order",
                                "id": cur.id,
                                "existing_status": cur.status.as_str(),
                                "requested_status": incoming.status.as_str(),
                            }),
                        });
                    }
                    if !has_finance_or_admin_control(actor)
                        && (norm_opt_control(&incoming.credit_status)
                            != norm_opt_control(&cur.credit_status)
                            || norm_opt_control(&incoming.delivery_block)
                                != norm_opt_control(&cur.delivery_block)
                            || norm_opt_control(&incoming.billing_block)
                                != norm_opt_control(&cur.billing_block))
                    {
                        return Err(MasterError::Forbidden(
                            "Finance or Admin permission is required to modify sales order credit_status, delivery_block, or billing_block. Request a governed block release instead.".into(),
                        ));
                    }
                    validate_sales_order_shipped_lines(cur, &incoming)?;
                }
            }
        }
        EntityKind::PurchaseOrder if !has_procurement_po_issue_control(actor) => {
            if let Ok(incoming) = serde_json::from_value::<PurchaseOrderRecord>(payload.clone()) {
                if incoming.status != PurchaseOrderStatus::Draft {
                    return Err(MasterError::Forbidden(
                        "Buyer approval is required to issue a purchase order; planners may only edit draft purchase orders.".into(),
                    ));
                }
                if let Some(existing) = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    MasterStore::get::<PurchaseOrderRecord>(conn, path_id)
                })? && existing.data.status != PurchaseOrderStatus::Draft
                {
                    return Err(MasterError::Forbidden(
                        "Buyer approval is required to modify an issued or closed purchase order.".into(),
                    ));
                }
            }
        }
        EntityKind::WorkOrder => {
            if let Ok(incoming) = serde_json::from_value::<WorkOrderRecord>(payload.clone())
                && let Some(existing) = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    MasterStore::get::<WorkOrderRecord>(conn, path_id)
                })?
            {
                authorize_any_for_company(
                    actor,
                    &existing.data.company,
                    permissions_for_master_kind(kind, MasterWriteAction::Update),
                )?;
                let live_ops = wip_lookup.and_then(|f| f(&existing.data.company, &existing.data.id));
                validate_work_order_wip_update(&existing.data, &incoming, live_ops.as_ref())?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MasterEngine;
    use crate::types::SalesOrderStatus;
    use bomcad_erp_core::{Currency, Unit};

    fn seed_partially_shipped_order() -> (TenantDb, SalesOrderRecord) {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let so: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-GOV-SHIP-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-01",
            "order_date": "2026-06-01",
            "requested_date": "2026-06-15",
            "currency": Currency::USD,
            "status": SalesOrderStatus::PartiallyShipped,
            "lines": [
                {
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve Assembly",
                    "qty_ordered": "10",
                    "qty_shipped": "4",
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                },
                {
                    "line_no": 2,
                    "item_id": "PART-B",
                    "description": "Seal Kit",
                    "qty_ordered": "5",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "40.00"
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
        (db, so)
    }

    #[test]
    fn sales_order_update_rejects_mutating_shipped_lines_even_for_admin() {
        let (db, so) = seed_partially_shipped_order();
        let admin = Actor::system_admin("admin-user");
        let sales_rep = Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };

        for actor in [&admin, &sales_rep] {
            // Deleting a shipped line is rejected.
            let mut deleted_line = so.clone();
            deleted_line.lines.retain(|l| l.line_no != 1);
            let err = MasterEngine::update_entity(
                &db,
                actor,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&deleted_line).unwrap(),
            )
            .expect_err("deleting shipped line fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains("cannot be removed")),
                "unexpected error: {err:?}"
            );

            // Changing item_id on a shipped line is rejected.
            let mut swapped_item = so.clone();
            swapped_item.lines[0].item_id = PartId::from("PART-SUB");
            let err = MasterEngine::update_entity(
                &db,
                actor,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&swapped_item).unwrap(),
            )
            .expect_err("changing item_id on shipped line fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains("cannot be changed")),
                "unexpected error: {err:?}"
            );

            // Reducing qty_ordered below qty_shipped is rejected.
            let mut reduced_qty = so.clone();
            reduced_qty.lines[0].qty_ordered = Decimal::from(3);
            let err = MasterEngine::update_entity(
                &db,
                actor,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&reduced_qty).unwrap(),
            )
            .expect_err("reducing qty_ordered below qty_shipped fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains("below the already-shipped quantity")),
                "unexpected error: {err:?}"
            );

            // Altering qty_shipped on a shipped line is rejected.
            let mut tampered_shipped = so.clone();
            tampered_shipped.lines[0].qty_shipped = Decimal::ZERO;
            let err = MasterEngine::update_entity(
                &db,
                actor,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&tampered_shipped).unwrap(),
            )
            .expect_err("changing qty_shipped fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains("shipped quantity")),
                "unexpected error: {err:?}"
            );

            // Fabricating qty_shipped on an unshipped line is rejected.
            let mut forged_shipped = so.clone();
            forged_shipped.lines[1].qty_shipped = Decimal::from(2);
            let err = MasterEngine::update_entity(
                &db,
                actor,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&forged_shipped).unwrap(),
            )
            .expect_err("fabricating qty_shipped on unshipped line fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains("shipped quantity")),
                "unexpected error: {err:?}"
            );

            // Changing unit_price on a shipped line is rejected.
            let mut repriced = so.clone();
            repriced.lines[0].unit_price = Decimal::from(199);
            let err = MasterEngine::update_entity(
                &db,
                actor,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&repriced).unwrap(),
            )
            .expect_err("changing unit_price on shipped line fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains("unit_price")),
                "unexpected error: {err:?}"
            );
        }

        // Non-finance user still receives Forbidden when altering delivery_block.
        let mut block_change = so.clone();
        block_change.delivery_block = Some("manual_hold".to_string());
        let err = MasterEngine::update_entity(
            &db,
            &sales_rep,
            "sales-orders",
            &so.id,
            1,
            serde_json::to_value(&block_change).unwrap(),
        )
        .expect_err("sales rep cannot alter delivery_block");
        assert!(matches!(err, MasterError::Forbidden(_)), "{err:?}");

        // Valid update preserving shipped line invariants (while repricing unshipped line 2) succeeds.
        let mut valid = so.clone();
        valid.customer_po = Some("PO-UPDATED-77".to_string());
        valid.lines[0].qty_ordered = Decimal::from(4);
        valid.lines[1].item_id = PartId::from("PART-C");
        valid.lines[1].unit_price = Decimal::from(45);
        let updated = MasterEngine::update_entity(
            &db,
            &sales_rep,
            "sales-orders",
            &so.id,
            1,
            serde_json::to_value(&valid).unwrap(),
        )
        .expect("valid update succeeds");
        assert_eq!(updated["data"]["customer_po"], "PO-UPDATED-77");
        assert_eq!(updated["data"]["lines"][0]["qty_ordered"], "4");
        assert_eq!(updated["data"]["lines"][1]["item_id"], "PART-C");
        assert_eq!(updated["data"]["lines"][1]["unit_price"], "45");
    }

    #[test]
    fn sales_order_update_rejects_terminal_statuses_even_for_admin() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-user");
        for status in [
            SalesOrderStatus::Shipped,
            SalesOrderStatus::Invoiced,
            SalesOrderStatus::Closed,
            SalesOrderStatus::Cancelled,
        ] {
            let so_id = format!("SO-GOV-TERM-{}", status.as_str());
            let so: SalesOrderRecord = serde_json::from_value(json!({
                "id": so_id,
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-01",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": Currency::USD,
                "status": status,
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve Assembly",
                    "qty_ordered": "10",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                }]
            }))
            .expect("sales order");
            db.with_writer_tx(|tx| {
                MasterStore::init_schema(tx)?;
                MasterStore::create(tx, &so)?;
                Ok(())
            })
            .expect("seed terminal order");

            let mut edited = so.clone();
            edited.customer_po = Some("PO-LATE".to_string());
            let err = MasterEngine::update_entity(
                &db,
                &admin,
                "sales-orders",
                &so.id,
                1,
                serde_json::to_value(&edited).unwrap(),
            )
            .expect_err("terminal order update fails");
            assert!(
                matches!(err, MasterError::Conflict { ref message, .. } if message.contains(status.as_str())),
                "unexpected error for {status:?}: {err:?}"
            );
        }
    }

    #[test]
    fn sales_order_update_rejects_execution_and_terminal_status_transitions() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-user");

        let make_so = |id: &str, status: SalesOrderStatus, qty_shipped: &str| -> SalesOrderRecord {
            serde_json::from_value(json!({
                "id": id,
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-01",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": Currency::USD,
                "status": status,
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve Assembly",
                    "qty_ordered": "10",
                    "qty_shipped": qty_shipped,
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                }]
            }))
            .expect("sales order")
        };

        let draft_so = make_so("SO-GOV-TRANS-DRAFT", SalesOrderStatus::Draft, "0");
        let conf_so = make_so("SO-GOV-TRANS-CONF", SalesOrderStatus::Confirmed, "0");
        let part_so = make_so("SO-GOV-TRANS-PART", SalesOrderStatus::PartiallyShipped, "4");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &draft_so)?;
            MasterStore::create(tx, &conf_so)?;
            MasterStore::create(tx, &part_so)?;
            Ok(())
        })
        .expect("seed orders");

        let blocked_targets = [
            SalesOrderStatus::PartiallyShipped,
            SalesOrderStatus::Shipped,
            SalesOrderStatus::Invoiced,
            SalesOrderStatus::Closed,
            SalesOrderStatus::Cancelled,
        ];

        for base in [&draft_so, &conf_so, &part_so] {
            for target in blocked_targets {
                if target == base.status {
                    continue;
                }
                let mut mutated = base.clone();
                mutated.status = target;
                let err = MasterEngine::update_entity(
                    &db,
                    &admin,
                    "sales-orders",
                    &base.id,
                    1,
                    serde_json::to_value(&mutated).unwrap(),
                )
                .expect_err("execution or terminal status transition rejected");
                assert!(
                    matches!(err, MasterError::Conflict { ref message, .. } if message.contains("/sales/orders/")),
                    "expected Conflict for {:?} -> {:?}, got {err:?}",
                    base.status,
                    target
                );
            }
        }

        // Benign header edits keeping the same status succeed.
        for base in [&conf_so, &part_so] {
            let mut edited = base.clone();
            edited.customer_po = Some("PO-HEADER-OK".to_string());
            let ok = MasterEngine::update_entity(
                &db,
                &admin,
                "sales-orders",
                &base.id,
                1,
                serde_json::to_value(&edited).unwrap(),
            )
            .expect("header edit preserving status succeeds");
            assert_eq!(ok["data"]["customer_po"], "PO-HEADER-OK");
            assert_eq!(ok["data"]["status"], base.status.as_str());
        }

        // Draft to Confirmed pre-execution transition remains permitted.
        let mut promoted = draft_so.clone();
        promoted.status = SalesOrderStatus::Confirmed;
        let ok = MasterEngine::update_entity(
            &db,
            &admin,
            "sales-orders",
            &draft_so.id,
            1,
            serde_json::to_value(&promoted).unwrap(),
        )
        .expect("draft to confirmed succeeds");
        assert_eq!(ok["data"]["status"], "confirmed");
    }

    #[test]
    fn sales_order_create_rejects_forged_status_shipped_qty_and_unauthorized_blocks() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-user");
        let sales_rep = Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };
        let accountant = Actor {
            id: "diane".to_string(),
            display_name: "Diane Accountant".to_string(),
            roles: vec![Role::Accountant],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };

        let build_payload = |id: &str,
                             status: SalesOrderStatus,
                             qty_shipped: &str,
                             credit_status: Option<&str>,
                             delivery_block: Option<&str>,
                             billing_block: Option<&str>| {
            json!({
                "id": id,
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-01",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": Currency::USD,
                "status": status,
                "credit_status": credit_status,
                "delivery_block": delivery_block,
                "billing_block": billing_block,
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve Assembly",
                    "qty_ordered": "10",
                    "qty_shipped": qty_shipped,
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                }]
            })
        };

        for actor in [&admin, &sales_rep] {
            for status in [
                SalesOrderStatus::PartiallyShipped,
                SalesOrderStatus::Shipped,
                SalesOrderStatus::Invoiced,
                SalesOrderStatus::Closed,
                SalesOrderStatus::Cancelled,
            ] {
                let id = format!("SO-FORGE-{}-{}", actor.id, status.as_str());
                let err = MasterEngine::create_entity(
                    &db,
                    actor,
                    "sales-orders",
                    build_payload(&id, status, "0", None, None, None),
                )
                .expect_err("forged execution or terminal status rejected");
                assert!(
                    matches!(err, MasterError::Conflict { ref message, .. } if message.contains(status.as_str())),
                    "expected Conflict for {status:?}, got {err:?}"
                );
            }

            let shipped_err = MasterEngine::create_entity(
                &db,
                actor,
                "sales-orders",
                build_payload(
                    &format!("SO-FORGE-SHIP-{}", actor.id),
                    SalesOrderStatus::Confirmed,
                    "3",
                    None,
                    None,
                    None,
                ),
            )
            .expect_err("non-zero qty_shipped on create rejected");
            assert!(
                matches!(shipped_err, MasterError::Conflict { ref message, .. } if message.contains("qty_shipped")),
                "expected Conflict for qty_shipped, got {shipped_err:?}"
            );
        }

        // Non-finance actor cannot set credit_status, delivery_block, or billing_block on create.
        for (id, credit, del_blk, bill_blk) in [
            ("SO-REP-CRED-REL", Some("released"), None, None),
            ("SO-REP-CRED-OK", Some("ok"), None, None),
            ("SO-REP-DEL-BLK", None, Some("manual_hold"), None),
            ("SO-REP-BILL-BLK", None, None, Some("billing_hold")),
        ] {
            let err = MasterEngine::create_entity(
                &db,
                &sales_rep,
                "sales-orders",
                build_payload(id, SalesOrderStatus::Confirmed, "0", credit, del_blk, bill_blk),
            )
            .expect_err("sales rep cannot set finance blocks or credit_status on create");
            assert!(
                matches!(err, MasterError::Forbidden(_)),
                "expected Forbidden for {id}, got {err:?}"
            );
        }

        // Legitimate Draft, Confirmed, and InProduction orders succeed for SalesRep.
        for (id, status) in [
            ("SO-CREATE-DRAFT", SalesOrderStatus::Draft),
            ("SO-CREATE-CONF", SalesOrderStatus::Confirmed),
            ("SO-CREATE-PROD", SalesOrderStatus::InProduction),
        ] {
            let ok = MasterEngine::create_entity(
                &db,
                &sales_rep,
                "sales-orders",
                build_payload(id, status, "0", None, None, None),
            )
            .expect("normal pre-execution order creation succeeds");
            assert_eq!(ok["data"]["status"], status.as_str());
        }

        // Finance actor can create a Confirmed order with credit_status and delivery_block.
        let fin_ok = MasterEngine::create_entity(
            &db,
            &accountant,
            "sales-orders",
            build_payload(
                "SO-CREATE-FIN-HOLD",
                SalesOrderStatus::Confirmed,
                "0",
                Some("blocked"),
                Some("CREDIT_HOLD"),
                None,
            ),
        )
        .expect("accountant can create order with blocks");
        assert_eq!(fin_ok["data"]["credit_status"], "blocked");
        assert_eq!(fin_ok["data"]["delivery_block"], "CREDIT_HOLD");
    }
}
