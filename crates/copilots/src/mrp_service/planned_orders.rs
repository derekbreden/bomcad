//! Planned order lifecycle: convert (WO / PR / PO / Subcontract PO / STO), firm, unfirm, split,
//! and batch-convert (`MD14` / `CO41`).

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    CompanyCode, EventEnvelope, EventStore, PartId, Permission, PlantId, Qty, Revision,
    StorageLocation, Unit, VendorId, WbsId,
};
use bomcad_master::{
    BomRecord, ItemKind, MasterStore, PlannedOrderKind as MasterPlannedOrderKind,
    PlannedOrderRecord, PlannedOrderStatus, PoLineRecord, PurchaseOrderRecord, PurchaseOrderStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, SpecialProcurement,
    WorkOrderComponentRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
    check_item_mmsta_block_db, has_master_schema,
};
use bomcad_mrp::{MrpOutput, PlannedOrderKind, PlanningSegment, run_mrp_v2};
use bomcad_ops::service::OpsServiceError;
use bomcad_ops::service::transfers::{plant_stock_report, save_transfer};
use bomcad_ops::service::work_orders::evaluate_work_order_availability;
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    SubcontractOperation, WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::{StoRow, TenantDb};
use bomcad_procure::{PoLine, PurchaseOrder};
use chrono::{Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mrp_hydration::{
    HydratedTenantMrp, hydrate_live_tenant_mrp, master_routing_to_ops, master_wc_to_ops,
    parse_planning_segment,
};
use crate::service::resolve_company_code;

use super::{
    MrpCaller, MrpError, MrpOutcome, MrpResult, enforce_tenant_write, enforce_tenant_write_any,
    parse_decimal_input, parse_opt_date, parse_planning_date,
};

#[derive(Debug, Default, Deserialize)]
pub struct ConvertPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default, alias = "target_kind")]
    pub target: Option<String>,
    #[serde(default)]
    pub is_subcontract: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, alias = "issue")]
    pub issue_immediately: Option<bool>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub source_plant: Option<String>,
    #[serde(default)]
    pub buyer: Option<String>,
    #[serde(default)]
    pub routing_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub qty: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub auto_release: Option<bool>,
    #[serde(default)]
    pub allow_missing_parts_override: Option<bool>,
    #[serde(default)]
    pub override_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FirmPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub qty: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct SplitPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    pub split_qty: Value,
    #[serde(default)]
    pub second_due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchConvertItem {
    pub planned_order_id: String,
    #[serde(default, alias = "target_kind")]
    pub target: Option<String>,
    #[serde(default)]
    pub is_subcontract: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, alias = "issue")]
    pub issue_immediately: Option<bool>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub source_plant: Option<String>,
    #[serde(default)]
    pub buyer: Option<String>,
    #[serde(default)]
    pub routing_id: Option<String>,
    #[serde(default)]
    pub auto_release: Option<bool>,
    #[serde(default)]
    pub allow_missing_parts_override: Option<bool>,
    #[serde(default)]
    pub override_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchConvertPlannedOrdersRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    pub conversions: Vec<BatchConvertItem>,
}

pub(crate) struct ConvertedOrderOutcome {
    pub planned_order_id: String,
    pub converted_kind: &'static str,
    pub converted_id: String,
    pub planned_order: PlannedOrderRecord,
    pub document: Value,
}

pub const PERMS_PLAN_ORDER_EDIT: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::ManageMasterData,
    Permission::Admin,
];

const PERMS_CONVERT_TO_PR: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::ApprovePo,
    Permission::ManageProcurementMaster,
    Permission::ManageMasterData,
    Permission::Admin,
];

const PERMS_CONVERT_TO_STO: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::ManageProcurementMaster,
    Permission::ManageMasterData,
    Permission::Admin,
];

pub const PERMS_CONVERT_ANY: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::ReleaseProduction,
    Permission::ApprovePo,
    Permission::ManageProcurementMaster,
    Permission::ManageMasterData,
    Permission::Admin,
];

fn has_any_human_perm(caller: &MrpCaller, perms: &[Permission]) -> bool {
    !caller.is_agent && perms.iter().any(|perm| caller.actor.has_permission(*perm))
}

fn map_master_err(err: bomcad_master::MasterError) -> MrpError {
    match err {
        bomcad_master::MasterError::Validation(m) => MrpError::Validation(m),
        bomcad_master::MasterError::Forbidden(m) => MrpError::Forbidden(m),
        bomcad_master::MasterError::NotFound(m) => MrpError::NotFound(m),
        bomcad_master::MasterError::Conflict { message, .. }
        | bomcad_master::MasterError::ReleasedRevisionConflict { message, .. } => {
            MrpError::Conflict(message)
        }
        bomcad_master::MasterError::MaterialStatusBlocked { message, .. } => {
            MrpError::Validation(message)
        }
        bomcad_master::MasterError::Erp(e) => e.into(),
    }
}

fn map_ops_err(err: OpsServiceError) -> MrpError {
    match err {
        OpsServiceError::Validation(m) => MrpError::Validation(m),
        OpsServiceError::Forbidden(m) => MrpError::Forbidden(m),
        OpsServiceError::NotFound(m) => MrpError::NotFound(m),
        OpsServiceError::Conflict(m) => MrpError::Conflict(m),
        OpsServiceError::Unprocessable { message, .. } => MrpError::Conflict(message),
        OpsServiceError::Erp(e) => e.into(),
    }
}

fn explode_wo_component_reservations(
    hydrated: &HydratedTenantMrp,
    parent_id: &PartId,
    plant_id: &PlantId,
    order_qty: Decimal,
    start_date: NaiveDate,
) -> Vec<ComponentReservation> {
    let mut totals_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut visited: BTreeSet<PartId> = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn recurse(
        hydrated: &HydratedTenantMrp,
        parent: &PartId,
        plant: &PlantId,
        parent_qty: Decimal,
        start_date: NaiveDate,
        visited: &mut BTreeSet<PartId>,
        totals: &mut BTreeMap<PartId, Decimal>,
    ) {
        if !visited.insert(parent.clone()) {
            return;
        }
        let Some(boms) = hydrated.active_boms.get(&(parent.clone(), plant.clone())) else {
            visited.remove(parent);
            return;
        };
        for bom in boms {
            if bom.valid_from.is_some_and(|vf| start_date < vf)
                || bom.valid_to.is_some_and(|vt| start_date > vt)
            {
                continue;
            }
            let base_qty = if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            };
            for line in &bom.lines {
                if line.is_optional || line.is_by_product || line.qty_per <= Decimal::ZERO {
                    continue;
                }
                if line.effective_from.is_some_and(|ef| start_date < ef)
                    || line.effective_to.is_some_and(|et| start_date > et)
                {
                    continue;
                }
                let scrap_factor = Decimal::ONE + bomcad_mrp::scrap_fraction(line.component_scrap_pct);
                let line_qty = ((line.qty_per / base_qty) * scrap_factor * parent_qty).normalize();
                if line_qty <= Decimal::ZERO {
                    continue;
                }
                let child_is_phantom = line.is_phantom
                    || hydrated
                        .items_by_id
                        .get(&line.component_item_id)
                        .is_some_and(|it| {
                            matches!(it.kind, ItemKind::Phantom)
                                || it.plant_mrp.get(plant.as_str()).is_some_and(|s| {
                                    matches!(s.special_procurement, SpecialProcurement::Phantom50)
                                })
                        });
                if child_is_phantom
                    && hydrated
                        .active_boms
                        .contains_key(&(line.component_item_id.clone(), plant.clone()))
                {
                    recurse(
                        hydrated,
                        &line.component_item_id,
                        plant,
                        line_qty,
                        start_date,
                        visited,
                        totals,
                    );
                } else {
                    *totals
                        .entry(line.component_item_id.clone())
                        .or_insert(Decimal::ZERO) += line_qty;
                }
            }
        }
        visited.remove(parent);
    }

    recurse(
        hydrated,
        parent_id,
        plant_id,
        order_qty,
        start_date,
        &mut visited,
        &mut totals_by_part,
    );

    totals_by_part
        .into_iter()
        .map(|(comp_id, req_qty)| {
            let item = hydrated.items_by_id.get(&comp_id);
            let comp_cost = item
                .map(|c| c.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            let comp_unit = item.map(|c| c.base_unit).unwrap_or(Unit::Ea);
            ComponentReservation {
                part_id: comp_id,
                required_qty: Qty::new(req_qty.normalize(), comp_unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: comp_cost,
                storage_location: StorageLocation::new("MAIN"),
                backflush: false,
            }
        })
        .collect()
}

fn build_wo_components_from_active_bom(
    hydrated: &HydratedTenantMrp,
    matched_bom: Option<&BomRecord>,
    plant_id: &PlantId,
    order_qty: Decimal,
    start_date: NaiveDate,
) -> Vec<WorkOrderComponentRecord> {
    let Some(root_bom) = matched_bom else {
        return Vec::new();
    };
    let mut totals_by_part: BTreeMap<PartId, (Decimal, Unit)> = BTreeMap::new();
    let mut visited: BTreeSet<PartId> = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn explode_bom(
        hydrated: &HydratedTenantMrp,
        bom: &BomRecord,
        plant: &PlantId,
        parent_qty: Decimal,
        start_date: NaiveDate,
        visited: &mut BTreeSet<PartId>,
        totals: &mut BTreeMap<PartId, (Decimal, Unit)>,
    ) {
        if !visited.insert(bom.parent_item_id.clone()) {
            return;
        }
        let base_qty = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &bom.lines {
            if line.is_optional || line.is_by_product || line.qty_per <= Decimal::ZERO {
                continue;
            }
            if line.effective_from.is_some_and(|ef| start_date < ef)
                || line.effective_to.is_some_and(|et| start_date > et)
            {
                continue;
            }
            let scrap_factor = Decimal::ONE + bomcad_mrp::scrap_fraction(line.component_scrap_pct);
            let line_qty = ((line.qty_per / base_qty) * scrap_factor * parent_qty)
                .round_dp(6)
                .normalize();
            if line_qty <= Decimal::ZERO {
                continue;
            }
            let child_is_phantom = line.is_phantom
                || hydrated
                    .items_by_id
                    .get(&line.component_item_id)
                    .is_some_and(|it| {
                        matches!(it.kind, ItemKind::Phantom)
                            || it.plant_mrp.get(plant.as_str()).is_some_and(|s| {
                                matches!(s.special_procurement, SpecialProcurement::Phantom50)
                            })
                    });
            if child_is_phantom
                && let Some(child_bom) = hydrated
                    .active_boms
                    .get(&(line.component_item_id.clone(), plant.clone()))
                    .and_then(|list| {
                        list.iter()
                            .find(|b| {
                                b.valid_from.is_none_or(|vf| start_date >= vf)
                                    && b.valid_to.is_none_or(|vt| start_date <= vt)
                            })
                            .or_else(|| list.first())
                    })
            {
                explode_bom(
                    hydrated,
                    child_bom,
                    plant,
                    line_qty,
                    start_date,
                    visited,
                    totals,
                );
            } else {
                let entry = totals
                    .entry(line.component_item_id.clone())
                    .or_insert((Decimal::ZERO, line.unit));
                entry.0 = (entry.0 + line_qty).round_dp(6).normalize();
            }
        }
        visited.remove(&bom.parent_item_id);
    }

    explode_bom(
        hydrated,
        root_bom,
        plant_id,
        order_qty,
        start_date,
        &mut visited,
        &mut totals_by_part,
    );

    totals_by_part
        .into_iter()
        .map(|(part_id, (req_qty, unit))| {
            let description = hydrated
                .items_by_id
                .get(&part_id)
                .map(|i| {
                    if !i.name.trim().is_empty() {
                        i.name.trim().to_string()
                    } else if !i.description.trim().is_empty() {
                        i.description.trim().to_string()
                    } else {
                        i.id.as_str().to_string()
                    }
                })
                .unwrap_or_else(|| part_id.as_str().to_string());
            WorkOrderComponentRecord {
                part_id,
                description,
                qty_required: req_qty,
                qty_issued: Decimal::ZERO,
                unit,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn convert_single_planned_order(
    db: &TenantDb,
    caller: &MrpCaller,
    hydrated: &HydratedTenantMrp,
    live_out: &MrpOutput,
    planned_order_id: &str,
    planning_date: NaiveDate,
    req: &ConvertPlannedOrderRequest,
) -> MrpResult<ConvertedOrderOutcome> {
    let company = &hydrated.company;

    let existing_master = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        MasterStore::get::<PlannedOrderRecord>(conn, planned_order_id)
    })?;

    if let Some(ref stored) = existing_master
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(MrpError::Conflict(format!(
            "planned order '{planned_order_id}' has already been converted to '{}'",
            stored.data.converted_ref.as_deref().unwrap_or("unknown")
        )));
    }

    let (
        part_id,
        plant_id,
        order_kind,
        is_master_subcon,
        qty,
        start_date,
        due_date,
        segment_str,
        root_pegging_ref,
    ) = if let Some(ref stored) = existing_master {
        let k = match stored.data.kind {
            MasterPlannedOrderKind::Make => PlannedOrderKind::Make,
            MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
                PlannedOrderKind::Buy
            }
            MasterPlannedOrderKind::Transfer => PlannedOrderKind::Transfer {
                source_plant: stored
                    .data
                    .source_plant
                    .clone()
                    .unwrap_or_else(|| hydrated.default_plant.clone()),
            },
        };
        (
            stored.data.part_id.clone(),
            stored.data.plant_id.clone(),
            k,
            matches!(stored.data.kind, MasterPlannedOrderKind::Subcontract),
            stored.data.qty,
            stored.data.start_date,
            stored.data.due_date,
            stored.data.segment.clone(),
            stored.data.root_pegging_ref.clone(),
        )
    } else if let Some(plo) = live_out
        .planned_orders
        .iter()
        .find(|p| p.id == planned_order_id)
    {
        let seg = live_out.order_segments.get(&plo.id).map(|s| s.to_string());
        let is_sub = live_out
            .subcontract_orders
            .iter()
            .any(|s| s.planned_order_id == plo.id);
        let root_ref = live_out
            .pegging_for_order(&plo.id)
            .first()
            .map(|l| l.root_demand_id.clone());
        (
            plo.part_id.clone(),
            plo.plant.clone(),
            plo.kind.clone(),
            is_sub,
            plo.qty,
            plo.start_date,
            plo.due_date,
            seg,
            root_ref,
        )
    } else if let (Some(pid_str), Some(qty_str)) = (&req.part_id, &req.qty) {
        let parsed_qty = qty_str
            .trim()
            .parse::<Decimal>()
            .map_err(|_| MrpError::Validation(format!("invalid qty '{qty_str}'")))?;
        if parsed_qty <= Decimal::ZERO {
            return Err(MrpError::Validation("qty must be positive".into()));
        }
        let start = parse_planning_date(req.start_date.as_deref())?;
        let due = parse_planning_date(req.due_date.as_deref())?;
        let plant = req
            .plant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PlantId::new)
            .unwrap_or_else(|| hydrated.default_plant.clone());
        let kind = match req
            .target
            .as_deref()
            .unwrap_or("pr")
            .to_ascii_lowercase()
            .as_str()
        {
            "wo" | "work_order" => PlannedOrderKind::Make,
            "sto" | "stock_transfer_order" | "transfer" => PlannedOrderKind::Transfer {
                source_plant: req
                    .source_plant
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PlantId::new)
                    .unwrap_or_else(|| hydrated.default_plant.clone()),
            },
            _ => PlannedOrderKind::Buy,
        };
        (
            PartId::new(pid_str),
            plant,
            kind,
            req.is_subcontract.unwrap_or(false),
            parsed_qty,
            start,
            due,
            None,
            None,
        )
    } else {
        return Err(MrpError::NotFound(format!(
            "planned order '{planned_order_id}' not found in MasterStore or live MRP output"
        )));
    };

    let item_rec = hydrated.items_by_id.get(&part_id);
    let plant_settings = item_rec.and_then(|i| i.plant_mrp.get(plant_id.as_str()));
    let is_subcontract = req.is_subcontract.unwrap_or(false)
        || is_master_subcon
        || plant_settings.is_some_and(|s| {
            matches!(s.special_procurement, SpecialProcurement::Subcontract30)
        });

    let target_norm = req
        .target
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match order_kind {
            PlannedOrderKind::Make => "wo".to_string(),
            PlannedOrderKind::Transfer { .. } => "sto".to_string(),
            PlannedOrderKind::Buy => {
                if is_subcontract {
                    "po".to_string()
                } else {
                    "pr".to_string()
                }
            }
        });

    let unit = item_rec.map(|i| i.base_unit).unwrap_or(Unit::Ea);
    let unit_cost = item_rec
        .map(|i| i.standard_unit_cost_6dp)
        .unwrap_or(Decimal::ZERO);
    let preferred_vendor = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new)
        .or_else(|| {
            live_out
                .planned_order_vendors
                .get(planned_order_id)
                .map(VendorId::new)
        })
        .or_else(|| plant_settings.and_then(|s| s.preferred_vendor_id.clone()));

    let segment = parse_planning_segment(segment_str.as_deref());
    let (seg_so_id, seg_wbs_id) = match &segment {
        PlanningSegment::SalesOrderMto(so) => (Some(so.clone()), None),
        PlanningSegment::ProjectWbs(wbs) => (None, Some(WbsId::new(wbs))),
        _ => (None, None),
    };

    let mut pending_master_wo: Option<WorkOrderRecord> = None;
    let mut pending_transfer = None;
    let (converted_kind, converted_id, mut created_doc): (&'static str, String, Value) =
        match target_norm.as_str() {
            "pr" | "purchase_requisition" => {
                enforce_tenant_write_any(caller, company, Some(&plant_id), PERMS_CONVERT_TO_PR)?;
                let seq = db.next_sequence("PR")?;
                let pr_id = format!("PR-{seq:06}");
                let pr_rec = PurchaseRequisitionRecord {
                    id: pr_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    item_id: part_id.clone(),
                    qty,
                    unit,
                    needed_date: due_date,
                    source_planned_order_id: Some(planned_order_id.to_string()),
                    preferred_vendor_id: preferred_vendor.clone(),
                    buyer: req.buyer.clone().or_else(|| Some(caller.actor.id.clone())),
                    status: PurchaseRequisitionStatus::Open,
                    converted_po_id: None,
                    item_category: "stock".to_string(),
                    description: None,
                    expense_account: None,
                    cost_center: None,
                    work_order_id: None,
                    estimated_unit_cost: None,
                    currency: None,
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &pr_rec)?;
                    Ok(())
                })?;
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(plant_id.clone()),
                    &caller.actor.id,
                    "mrp-convert",
                    "pr",
                    &pr_id,
                    "pr.created",
                    serde_json::to_value(&pr_rec).unwrap_or(Value::Null),
                );
                db.append(&[ev])?;
                (
                    "purchase_requisition",
                    pr_id,
                    serde_json::to_value(&pr_rec).unwrap_or(Value::Null),
                )
            }
            "po" | "purchase_order" => {
                enforce_tenant_write_any(
                    caller,
                    company,
                    Some(&plant_id),
                    &[
                        Permission::EditPlanningParams,
                        Permission::ApprovePo,
                        Permission::ManageProcurementMaster,
                        Permission::Admin,
                    ],
                )?;
                let status_norm = req
                    .status
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                let can_issue_po = !caller.is_agent
                    && (caller.actor.has_permission(Permission::ApprovePo)
                        || caller.actor.has_permission(Permission::Admin))
                    && caller.actor.can_access_scope(company, Some(&plant_id));
                let want_issued = match (status_norm.as_deref(), req.issue_immediately) {
                    (Some("issued" | "approved"), Some(false)) => {
                        return Err(MrpError::Validation(
                            "status 'issued' conflicts with issue_immediately=false".into(),
                        ));
                    }
                    (Some("draft"), Some(true)) => {
                        return Err(MrpError::Validation(
                            "status 'draft' conflicts with issue_immediately=true".into(),
                        ));
                    }
                    (Some("issued" | "approved"), _) | (None, Some(true)) => true,
                    (Some("draft"), _) | (None, Some(false)) => false,
                    (Some(other), _) => {
                        return Err(MrpError::Validation(format!(
                            "unsupported purchase order status '{other}'; expected 'draft' or 'issued'"
                        )));
                    }
                    (None, None) => can_issue_po,
                };
                if want_issued && !can_issue_po {
                    return Err(MrpError::Forbidden(
                        "Buyer approval (ApprovePo permission) is required to issue a purchase order directly. Omit status or request status 'draft' to create a draft purchase order for buyer review.".into(),
                    ));
                }

                check_item_mmsta_block_db(db, part_id.as_str(), plant_id.as_str(), "PO")
                    .map_err(map_master_err)?;
                let vendor = preferred_vendor.unwrap_or_else(|| VendorId::new("V-DEFAULT"));
                let seq = db.next_sequence("PO")?;
                let po_id = format!("PO-{seq:06}");
                let desc = item_rec
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| part_id.as_str().to_string());
                let po_status = if want_issued {
                    PurchaseOrderStatus::Issued
                } else {
                    PurchaseOrderStatus::Draft
                };
                let po_rec = PurchaseOrderRecord {
                    id: po_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    vendor_id: vendor.clone(),
                    order_date: planning_date,
                    expected_date: Some(due_date),
                    currency: hydrated.currency,
                    is_subcontract,
                    parent_wo_id: None,
                    status: po_status,
                    lines: vec![PoLineRecord {
                        line_no: 1,
                        item_id: part_id.clone(),
                        description: desc.clone(),
                        unit_cost,
                        unit,
                        qty_ordered: qty,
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
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &po_rec)?;
                    Ok(())
                })?;

                let po_line = PoLine {
                    line_no: 1,
                    part_id: part_id.clone(),
                    description: desc,
                    ordered_qty: qty,
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit,
                    unit_price: unit_cost,
                    weight_kg_per_unit: None,
                    wbs_id: seg_wbs_id.clone(),
                    expected_delivery: Some(due_date),
                };
                let mut po_agg = PurchaseOrder::draft(
                    po_id.clone(),
                    company.clone(),
                    plant_id.clone(),
                    vendor,
                    hydrated.currency,
                    hydrated.currency,
                    Decimal::ONE,
                    None,
                    vec![po_line],
                    &caller.actor,
                    db,
                    "mrp-convert",
                )?;
                if want_issued {
                    po_agg.approve(&caller.actor, db, "mrp-convert")?;
                }

                (
                    if is_subcontract {
                        "subcontract_purchase_order"
                    } else {
                        "purchase_order"
                    },
                    po_id,
                    serde_json::to_value(&po_rec).unwrap_or(Value::Null),
                )
            }
            "sto" | "stock_transfer_order" | "transfer" => {
                enforce_tenant_write_any(caller, company, Some(&plant_id), PERMS_CONVERT_TO_STO)?;
                let supplying_plant = req
                    .source_plant
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PlantId::new)
                    .or_else(|| match &order_kind {
                        PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                        _ => None,
                    })
                    .or_else(|| plant_settings.and_then(|s| s.source_plant.clone()))
                    .ok_or_else(|| {
                        MrpError::Validation(format!(
                            "STO conversion for '{planned_order_id}' requires source_plant (none configured on item or request)"
                        ))
                    })?;
                if supplying_plant == plant_id {
                    return Err(MrpError::Validation(format!(
                        "STO supplying_plant '{}' cannot equal receiving_plant '{}'",
                        supplying_plant.as_str(),
                        plant_id.as_str()
                    )));
                }
                enforce_tenant_write_any(caller, company, Some(&supplying_plant), PERMS_CONVERT_TO_STO)?;
                let expected = db.latest_seq()?;
                let report = plant_stock_report(db, &caller.actor, company, Some(part_id.to_string()))
                    .map_err(|err| MrpError::Internal(err.to_string()))?;
                let lane = (supplying_plant.as_str(), plant_id.as_str());
                let due_date = report.check_request(
                    part_id.as_str(), lane, qty, planning_date, Some(due_date), Some(planned_order_id),
                ).map_err(MrpError::Validation)?;
                let start_date = report.route(part_id.as_str(), lane.0, lane.1, planning_date).ship_by(due_date);
                let seq = db.next_sequence("STO")?;
                let sto_id = format!("STO-{seq:06}");
                let sto_payload = json!({
                    "sto_id": sto_id,
                    "company": company.as_str(),
                    "supplying_plant": supplying_plant.as_str(),
                    "receiving_plant": plant_id.as_str(),
                    "part_id": part_id.as_str(),
                    "qty_ordered": qty.to_string(),
                    "qty_in_transit": "0",
                    "qty_received": "0",
                    "unit": unit.code(),
                    "start_date": start_date.to_string(),
                    "due_date": due_date.to_string(),
                    "status": "open",
                    "segment": segment_str,
                    "source_planned_order_id": planned_order_id,
                });
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(plant_id.clone()),
                    &caller.actor.id,
                    "mrp-convert",
                    "sto",
                    &sto_id,
                    "sto.created",
                    sto_payload.clone(),
                );
                let sto_row = StoRow {
                    sto_id: sto_id.clone(),
                    company: company.clone(),
                    supplying_plant: supplying_plant.as_str().to_string(),
                    receiving_plant: plant_id.as_str().to_string(),
                    part_id: part_id.as_str().to_string(),
                    qty_ordered_str: qty.normalize().to_string(),
                    qty_in_transit_str: "0".to_string(),
                    qty_received_str: "0".to_string(),
                    due_date: Some(due_date.to_string()),
                    status: "open".to_string(),
                    segment: segment_str.clone(),
                    payload_json: serde_json::to_string(&sto_payload)
                        .unwrap_or_else(|_| "{}".to_string()),
                    updated_seq: 0,
                    updated_at: Utc::now().to_rfc3339(),
                };
                pending_transfer = Some((ev, sto_row, expected, start_date));
                ("stock_transfer_order", sto_id, sto_payload)
            }
            "wo" | "work_order" => {
                enforce_tenant_write(caller, company, Some(&plant_id), Permission::WriteDraft)?;
                enforce_tenant_write(
                    caller,
                    company,
                    Some(&plant_id),
                    Permission::ReleaseProduction,
                )?;
                check_item_mmsta_block_db(db, part_id.as_str(), plant_id.as_str(), "WO")
                    .map_err(map_master_err)?;
                let auto_release = req.auto_release.unwrap_or(false);
                let allow_missing_override = req.allow_missing_parts_override.unwrap_or(false);

                let matched_routing = req
                    .routing_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|rid| hydrated.master_routings.iter().find(|r| r.id == rid))
                    .or_else(|| {
                        hydrated.master_routings.iter().find(|r| {
                            r.item_id == part_id && r.plant_id == plant_id && !r.ops.is_empty()
                        })
                    })
                    .or_else(|| {
                        hydrated
                            .master_routings
                            .iter()
                            .find(|r| r.item_id == part_id && !r.ops.is_empty())
                    });

                let matched_bom = hydrated
                    .active_boms
                    .get(&(part_id.clone(), plant_id.clone()))
                    .and_then(|list| {
                        list.iter()
                            .find(|b| {
                                b.valid_from.is_none_or(|vf| start_date >= vf)
                                    && b.valid_to.is_none_or(|vt| start_date <= vt)
                            })
                            .or_else(|| list.first())
                    });

                let revision = matched_bom
                    .map(|b| b.revision.clone())
                    .or_else(|| matched_routing.map(|r| r.revision.clone()))
                    .unwrap_or_else(|| Revision::new("A"));
                let routing_id_str = matched_routing
                    .map(|r| r.id.clone())
                    .or_else(|| req.routing_id.clone())
                    .unwrap_or_else(|| format!("RT-{}", part_id.as_str()));

                let wo_components = build_wo_components_from_active_bom(
                    hydrated,
                    matched_bom,
                    &plant_id,
                    qty,
                    start_date,
                );

                let plant_cal = hydrated
                    .mrp_input
                    .plant_calendars
                    .get(&plant_id)
                    .cloned()
                    .unwrap_or_else(|| hydrated.mrp_input.calendar.clone());

                let mut ops = OpsEngine::new("mrp-convert");
                let _ = ops.replay_orders_from_store(db, Some(company));
                let mut registered_wcs: BTreeSet<String> = BTreeSet::new();
                for wc in &hydrated.master_wcs {
                    let cal = hydrated
                        .mrp_input
                        .plant_calendars
                        .get(&wc.plant_id)
                        .cloned()
                        .unwrap_or_else(|| plant_cal.clone());
                    let (ops_wc, ext) = master_wc_to_ops(wc, hydrated.currency, cal);
                    registered_wcs.insert(wc.id.clone());
                    let _ = ops.register_work_center(ops_wc);
                    let _ = ops.register_work_center_extensions(&wc.id, ext);
                }

                let routing_id = RoutingId::new(&routing_id_str);
                if let Some(real_rt) = matched_routing {
                    for op in &real_rt.ops {
                        if registered_wcs.insert(op.work_center_id.clone()) {
                            let _ = ops.register_work_center(WorkCenter {
                                id: WorkCenterId::new(&op.work_center_id),
                                plant: plant_id.clone(),
                                name: op.work_center_id.clone(),
                                kind: WorkCenterKind::Cnc,
                                daily_capacity_minutes: 480,
                                labor_rate_per_hr: Decimal::from(65),
                                machine_rate_per_hr: Decimal::from(45),
                                currency: hydrated.currency,
                                cost_center: None,
                                calendar: plant_cal.clone(),
                            });
                        }
                    }
                    let ops_routing = master_routing_to_ops(real_rt);
                    let _ = ops.register_routing(ops_routing);
                    for op in &real_rt.ops {
                        if op.is_outside_process {
                            let sub = SubcontractOperation {
                                is_outside_process: true,
                                subcontract_vendor_id: op
                                    .subcontract_vendor_id
                                    .as_ref()
                                    .map(|v| v.as_str().to_string()),
                                outside_min_lot_charge: op
                                    .outside_min_lot_charge
                                    .unwrap_or(Decimal::ZERO),
                                outside_per_unit_charge: op
                                    .outside_per_unit_charge
                                    .unwrap_or(Decimal::ZERO),
                                process_spec: Some(op.name.clone()),
                                lead_time_days: 5,
                            };
                            let _ = ops.register_subcontract_operation(&routing_id, op.op_seq, sub);
                        }
                    }
                } else {
                    let fallback_wc_id = hydrated
                        .master_wcs
                        .iter()
                        .find(|w| w.plant_id == plant_id)
                        .map(|w| WorkCenterId::new(&w.id))
                        .unwrap_or_else(|| {
                            let id = WorkCenterId::new(format!("WC-{}-DEFAULT", plant_id.as_str()));
                            let _ = ops.register_work_center(WorkCenter {
                                id: id.clone(),
                                plant: plant_id.clone(),
                                name: "Default Shop Work Center".to_string(),
                                kind: WorkCenterKind::Assembly,
                                daily_capacity_minutes: 480,
                                labor_rate_per_hr: Decimal::from(65),
                                machine_rate_per_hr: Decimal::from(45),
                                currency: hydrated.currency,
                                cost_center: None,
                                calendar: plant_cal.clone(),
                            });
                            id
                        });
                    let _ = ops.register_routing(Routing {
                        id: routing_id.clone(),
                        part_id: part_id.clone(),
                        revision: revision.clone(),
                        plant: plant_id.clone(),
                        operations: vec![RoutingOperation {
                            seq: 10,
                            work_center_id: fallback_wc_id,
                            description: format!("Produce {}", part_id.as_str()),
                            setup_minutes: Decimal::from(15),
                            run_minutes_per_unit: Decimal::from(10),
                            queue_minutes: Decimal::ZERO,
                            linked_plate_or_guide: None,
                        }],
                    });
                }

                let reservations =
                    explode_wo_component_reservations(hydrated, &part_id, &plant_id, qty, start_date);

                let mut wo_rec = WorkOrderRecord {
                    id: String::new(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    item_id: part_id.clone(),
                    revision: revision.clone(),
                    qty_ordered: qty,
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: seg_so_id.clone(),
                    wbs_id: seg_wbs_id.clone(),
                    bom_id: matched_bom.map(|b| b.id.clone()),
                    routing_id: Some(routing_id_str),
                    start_date,
                    due_date,
                    status: MasterWorkOrderStatus::Planned,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".to_string(),
                    is_rush: false,
                    components: wo_components,
                };

                if auto_release && !allow_missing_override && !wo_rec.components.is_empty() {
                    let availability =
                        evaluate_work_order_availability(db, company, &wo_rec, Some(&ops))
                            .map_err(map_ops_err)?;
                    if availability.missing_count > 0 {
                        let summary = availability
                            .missing_parts
                            .iter()
                            .map(|mp| format!("{} (short {})", mp.part_id, mp.shortfall))
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(MrpError::Conflict(format!(
                            "MISSING_PARTS: cannot release work order for '{}' at plant '{}': {} component(s) short of available stock ({}). Convert as Planned (auto_release: false) or pass allow_missing_parts_override: true.",
                            part_id.as_str(),
                            plant_id.as_str(),
                            availability.missing_count,
                            summary
                        )));
                    }
                }

                let seq = db.next_sequence("WO")?;
                let wo_id = format!("WO-{seq:06}");

                let wo_outcome = ops.create_work_order(
                    db,
                    &caller.actor,
                    CreateWorkOrderInput {
                        id: WorkOrderId::new(&wo_id),
                        company: company.clone(),
                        plant: plant_id.clone(),
                        part_id: part_id.clone(),
                        revision,
                        planned_qty: Qty::new(qty, unit),
                        routing_id,
                        wbs_id: seg_wbs_id,
                        currency: hydrated.currency,
                        functional_currency: hydrated.currency,
                        fx_rate: Decimal::ONE,
                        standard_unit_cost: (unit_cost > Decimal::ZERO).then_some(unit_cost),
                        planned_start: start_date,
                        planned_due: due_date,
                        git_commit: None,
                        reservations,
                    },
                )?;
                wo_rec.id = wo_id.clone();
                if auto_release {
                    ops.release_work_order(db, &caller.actor, &wo_outcome.order.id, planning_date)?;
                    wo_rec.status = MasterWorkOrderStatus::Released;
                }
                let doc = serde_json::to_value(&wo_rec).unwrap_or(Value::Null);
                pending_master_wo = Some(wo_rec);

                ("work_order", wo_id, doc)
            }
            other => {
                return Err(MrpError::Validation(format!(
                    "unsupported planned order conversion target '{other}'; expected 'pr', 'po', 'wo', or 'sto'"
                )));
            }
        };

    let updated_plo = PlannedOrderRecord {
        id: planned_order_id.to_string(),
        company: company.clone(),
        plant_id,
        part_id,
        segment: segment_str,
        kind: match order_kind {
            PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
            PlannedOrderKind::Buy => {
                if is_subcontract {
                    MasterPlannedOrderKind::Subcontract
                } else {
                    MasterPlannedOrderKind::Buy
                }
            }
            PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
        },
        qty,
        start_date: pending_transfer.as_ref().map_or(start_date, |(_, _, _, ship)| *ship),
        due_date,
        firmed: true,
        root_pegging_ref,
        source_plant: match order_kind {
            PlannedOrderKind::Transfer { source_plant } => Some(source_plant),
            _ => None,
        },
        status: PlannedOrderStatus::Converted,
        converted_ref: Some(converted_id.clone()),
    };
    db.with_writer_tx(|tx| {
        if let Some((event, row, expected, _)) = pending_transfer {
            let transfer = save_transfer(tx, event, row, Some(expected))?;
            created_doc = serde_json::to_value(&transfer)?;
        }
        if let Some(ref wo_rec) = pending_master_wo {
            MasterStore::create(tx, wo_rec)?;
        }
        if let Some(stored) = existing_master {
            MasterStore::update(tx, &updated_plo, stored.version)?;
        } else {
            MasterStore::create(tx, &updated_plo)?;
        }
        Ok(())
    })?;

    Ok(ConvertedOrderOutcome {
        planned_order_id: planned_order_id.to_string(),
        converted_kind,
        converted_id,
        planned_order: updated_plo,
        document: created_doc,
    })
}

pub fn convert_planned_order(
    db: &TenantDb,
    caller: &MrpCaller,
    planned_order_id: &str,
    req: ConvertPlannedOrderRequest,
) -> MrpResult<MrpOutcome> {
    if !has_any_human_perm(caller, PERMS_CONVERT_ANY) {
        return Err(MrpError::Forbidden(
            "Converting planned orders requires a human user with planning or procurement permissions".into(),
        ));
    }
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(db, &company, req.plant.as_deref(), planning_date, None)?;
    let live_out = run_mrp_v2(&hydrated.mrp_input)?;

    let outcome = convert_single_planned_order(
        db,
        caller,
        &hydrated,
        &live_out,
        planned_order_id,
        planning_date,
        &req,
    )?;

    let override_reason = req
        .override_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let missing_parts_override =
        req.auto_release.unwrap_or(false) && req.allow_missing_parts_override.unwrap_or(false);

    Ok(MrpOutcome {
        data: json!({
            "planned_order_id": outcome.planned_order_id,
            "converted_kind": outcome.converted_kind,
            "converted_id": outcome.converted_id,
            "planned_order": outcome.planned_order,
            "document": outcome.document,
        }),
        events: vec![json!({
            "kind": "mrp.planned_order_converted",
            "company": company.as_str(),
            "planned_order_id": outcome.planned_order_id,
            "target_kind": outcome.converted_kind,
            "target_id": outcome.converted_id,
            "missing_parts_override": missing_parts_override,
            "override_reason": override_reason,
            "actor": caller.actor.id,
        })],
    })
}

fn hydrate_live_planned_order_record(
    db: &TenantDb,
    company: &CompanyCode,
    plant: Option<&str>,
    planning_date: NaiveDate,
    planned_order_id: &str,
) -> MrpResult<PlannedOrderRecord> {
    let hydrated = hydrate_live_tenant_mrp(db, company, plant, planning_date, None)?;
    let live_out = run_mrp_v2(&hydrated.mrp_input)?;
    let plo = live_out
        .planned_orders
        .iter()
        .find(|p| p.id == planned_order_id)
        .ok_or_else(|| {
            MrpError::NotFound(format!(
                "planned order '{planned_order_id}' not found in MasterStore or live MRP output"
            ))
        })?;
    let is_sub = live_out
        .subcontract_orders
        .iter()
        .any(|s| s.planned_order_id == plo.id);
    Ok(PlannedOrderRecord {
        id: plo.id.clone(),
        company: company.clone(),
        plant_id: plo.plant.clone(),
        part_id: plo.part_id.clone(),
        segment: live_out.order_segments.get(&plo.id).map(|s| s.to_string()),
        kind: match plo.kind {
            PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
            PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
            PlannedOrderKind::Buy => {
                if is_sub {
                    MasterPlannedOrderKind::Subcontract
                } else {
                    MasterPlannedOrderKind::Buy
                }
            }
        },
        qty: plo.qty,
        start_date: plo.start_date,
        due_date: plo.due_date,
        firmed: true,
        root_pegging_ref: live_out
            .pegging_for_order(&plo.id)
            .first()
            .map(|l| l.root_demand_id.clone()),
        source_plant: match &plo.kind {
            PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
            _ => None,
        },
        status: PlannedOrderStatus::Firmed,
        converted_ref: None,
    })
}

pub fn firm_planned_order(
    db: &TenantDb,
    caller: &MrpCaller,
    planned_order_id: &str,
    req: FirmPlannedOrderRequest,
) -> MrpResult<MrpOutcome> {
    if !has_any_human_perm(caller, PERMS_PLAN_ORDER_EDIT) {
        return Err(MrpError::Forbidden(
            "Firming planned orders requires a human user with planning permissions".into(),
        ));
    }
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;

    let existing = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        MasterStore::get::<PlannedOrderRecord>(conn, planned_order_id)
    })?;
    if let Some(ref stored) = existing
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(MrpError::Conflict(format!(
            "planned order '{planned_order_id}' has already been converted"
        )));
    }

    let mut record = if let Some(ref stored) = existing {
        stored.data.clone()
    } else {
        hydrate_live_planned_order_record(
            db,
            &company,
            req.plant.as_deref(),
            planning_date,
            planned_order_id,
        )?
    };

    enforce_tenant_write_any(
        caller,
        &company,
        Some(&record.plant_id),
        PERMS_PLAN_ORDER_EDIT,
    )?;

    if let Some(s) = parse_opt_date(req.start_date.as_deref(), "start_date")? {
        record.start_date = s;
    }
    if let Some(d) = parse_opt_date(req.due_date.as_deref(), "due_date")? {
        record.due_date = d;
    }
    if let Some(ref qv) = req.qty {
        let q = parse_decimal_input(qv, "qty")?;
        if q <= Decimal::ZERO {
            return Err(MrpError::Validation("qty must be positive".into()));
        }
        record.qty = q;
    }
    record.firmed = true;
    record.status = PlannedOrderStatus::Firmed;

    db.with_writer_tx(|tx| {
        if let Some(stored) = existing {
            MasterStore::update(tx, &record, stored.version)?;
        } else {
            MasterStore::create(tx, &record)?;
        }
        Ok(())
    })?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(record.plant_id.clone()),
        &caller.actor.id,
        "mrp-firm",
        "planned_order",
        &record.id,
        "mrp.planned_order_firmed",
        serde_json::to_value(&record).unwrap_or(Value::Null),
    );
    db.append(&[ev])?;

    Ok(MrpOutcome {
        data: json!({ "planned_order": record }),
        events: vec![json!({
            "kind": "mrp.planned_order_firmed",
            "company": company.as_str(),
            "planned_order_id": record.id,
            "actor": caller.actor.id,
        })],
    })
}

pub fn unfirm_planned_order(
    db: &TenantDb,
    caller: &MrpCaller,
    planned_order_id: &str,
    req: FirmPlannedOrderRequest,
) -> MrpResult<MrpOutcome> {
    if !has_any_human_perm(caller, PERMS_PLAN_ORDER_EDIT) {
        return Err(MrpError::Forbidden(
            "Unfirming planned orders requires a human user with planning permissions".into(),
        ));
    }
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<PlannedOrderRecord>(conn, planned_order_id)
        })?
        .ok_or_else(|| {
            MrpError::NotFound(format!(
                "planned order '{planned_order_id}' not found in MasterStore"
            ))
        })?;
    if stored.data.status == PlannedOrderStatus::Converted {
        return Err(MrpError::Conflict(format!(
            "planned order '{planned_order_id}' has already been converted"
        )));
    }
    enforce_tenant_write_any(
        caller,
        &company,
        Some(&stored.data.plant_id),
        PERMS_PLAN_ORDER_EDIT,
    )?;

    let mut updated = stored.data;
    updated.firmed = false;
    updated.status = PlannedOrderStatus::Planned;

    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &updated, stored.version)?;
        Ok(())
    })?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        "mrp-unfirm",
        "planned_order",
        &updated.id,
        "mrp.planned_order_unfirmed",
        serde_json::to_value(&updated).unwrap_or(Value::Null),
    );
    db.append(&[ev])?;

    Ok(MrpOutcome {
        data: json!({ "planned_order": updated }),
        events: vec![json!({
            "kind": "mrp.planned_order_unfirmed",
            "company": company.as_str(),
            "planned_order_id": updated.id,
            "actor": caller.actor.id,
        })],
    })
}

pub fn split_planned_order(
    db: &TenantDb,
    caller: &MrpCaller,
    planned_order_id: &str,
    req: SplitPlannedOrderRequest,
) -> MrpResult<MrpOutcome> {
    if !has_any_human_perm(caller, PERMS_PLAN_ORDER_EDIT) {
        return Err(MrpError::Forbidden(
            "Splitting planned orders requires a human user with planning permissions".into(),
        ));
    }
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let split_qty = parse_decimal_input(&req.split_qty, "split_qty")?;
    if split_qty <= Decimal::ZERO {
        return Err(MrpError::Validation(
            "split_qty must be strictly positive".into(),
        ));
    }

    let existing = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        MasterStore::get::<PlannedOrderRecord>(conn, planned_order_id)
    })?;
    if let Some(ref stored) = existing
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(MrpError::Conflict(format!(
            "planned order '{planned_order_id}' has already been converted"
        )));
    }

    let base_rec = if let Some(ref stored) = existing {
        stored.data.clone()
    } else {
        hydrate_live_planned_order_record(
            db,
            &company,
            req.plant.as_deref(),
            planning_date,
            planned_order_id,
        )?
    };

    enforce_tenant_write_any(
        caller,
        &company,
        Some(&base_rec.plant_id),
        PERMS_PLAN_ORDER_EDIT,
    )?;

    if split_qty >= base_rec.qty {
        return Err(MrpError::Validation(format!(
            "split_qty ({split_qty}) must be strictly less than original planned order qty ({})",
            base_rec.qty
        )));
    }

    let first_qty = (base_rec.qty - split_qty).normalize();
    let second_due = parse_opt_date(req.second_due_date.as_deref(), "second_due_date")?
        .unwrap_or(base_rec.due_date);
    let span = (base_rec.due_date - base_rec.start_date).num_days().max(0);
    let second_start = second_due - Duration::days(span);

    let seq = db.next_sequence("PLO-SPLIT")?;
    let split_id = format!("{}-S{seq:02}", base_rec.id);

    let mut first_plo = base_rec.clone();
    first_plo.qty = first_qty;
    first_plo.firmed = true;
    first_plo.status = PlannedOrderStatus::Firmed;

    let mut second_plo = base_rec;
    second_plo.id = split_id;
    second_plo.qty = split_qty.normalize();
    second_plo.start_date = second_start;
    second_plo.due_date = second_due;
    second_plo.firmed = true;
    second_plo.status = PlannedOrderStatus::Firmed;
    second_plo.converted_ref = None;

    db.with_writer_tx(|tx| {
        if let Some(stored) = existing {
            MasterStore::update(tx, &first_plo, stored.version)?;
        } else {
            MasterStore::create(tx, &first_plo)?;
        }
        MasterStore::create(tx, &second_plo)?;
        Ok(())
    })?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(first_plo.plant_id.clone()),
        &caller.actor.id,
        "mrp-split",
        "planned_order",
        &first_plo.id,
        "mrp.planned_order_split",
        json!({
            "original_planned_order": first_plo,
            "split_planned_order": second_plo,
        }),
    );
    db.append(&[ev])?;

    Ok(MrpOutcome {
        data: json!({
            "original_planned_order": first_plo,
            "split_planned_order": second_plo,
        }),
        events: vec![json!({
            "kind": "mrp.planned_order_split",
            "company": company.as_str(),
            "original_planned_order_id": first_plo.id,
            "split_planned_order_id": second_plo.id,
            "actor": caller.actor.id,
        })],
    })
}

pub fn batch_convert_planned_orders(
    db: &TenantDb,
    caller: &MrpCaller,
    req: BatchConvertPlannedOrdersRequest,
) -> MrpResult<MrpOutcome> {
    if !has_any_human_perm(caller, PERMS_CONVERT_ANY) {
        return Err(MrpError::Forbidden(
            "Converting planned orders requires a human user with planning or procurement permissions".into(),
        ));
    }
    if req.conversions.is_empty() {
        return Err(MrpError::Validation(
            "batch-convert requires at least one conversion item".into(),
        ));
    }

    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(db, &company, req.plant.as_deref(), planning_date, None)?;
    let live_out = run_mrp_v2(&hydrated.mrp_input)?;

    let mut converted: Vec<Value> = Vec::with_capacity(req.conversions.len());
    let mut errors: Vec<Value> = Vec::new();
    let mut first_forbidden: Option<MrpError> = None;

    for item in &req.conversions {
        let single_req = ConvertPlannedOrderRequest {
            company: req.company.clone(),
            plant: req.plant.clone(),
            planning_date: req.planning_date.clone(),
            target: item.target.clone(),
            is_subcontract: item.is_subcontract,
            status: item.status.clone(),
            issue_immediately: item.issue_immediately,
            vendor_id: item.vendor_id.clone(),
            source_plant: item.source_plant.clone(),
            buyer: item.buyer.clone(),
            routing_id: item.routing_id.clone(),
            part_id: None,
            qty: None,
            start_date: None,
            due_date: None,
            auto_release: item.auto_release,
            allow_missing_parts_override: item.allow_missing_parts_override,
            override_reason: item.override_reason.clone(),
        };
        match convert_single_planned_order(
            db,
            caller,
            &hydrated,
            &live_out,
            item.planned_order_id.trim(),
            planning_date,
            &single_req,
        ) {
            Ok(outcome) => {
                converted.push(json!({
                    "planned_order_id": outcome.planned_order_id,
                    "converted_kind": outcome.converted_kind,
                    "converted_id": outcome.converted_id,
                    "planned_order": outcome.planned_order,
                    "document": outcome.document,
                }));
            }
            Err(err) => {
                if matches!(err, MrpError::Forbidden(_)) && first_forbidden.is_none() {
                    first_forbidden = Some(err);
                    continue;
                }
                let code = match &err {
                    MrpError::Validation(_) => "VALIDATION_ERROR",
                    MrpError::Forbidden(_) => "FORBIDDEN",
                    MrpError::NotFound(_) => "NOT_FOUND",
                    MrpError::Conflict(_) => "CONFLICT",
                    MrpError::Internal(_) => "INTERNAL_ERROR",
                };
                errors.push(json!({
                    "planned_order_id": item.planned_order_id,
                    "code": code,
                    "message": err.to_string(),
                }));
            }
        }
    }

    if converted.is_empty()
        && let Some(forb) = first_forbidden
    {
        return Err(forb);
    }

    let events = if !converted.is_empty() {
        vec![json!({
            "kind": "mrp.planned_orders_batch_converted",
            "company": company.as_str(),
            "converted_count": converted.len(),
            "failed_count": errors.len(),
            "actor": caller.actor.id,
        })]
    } else {
        Vec::new()
    };

    Ok(MrpOutcome {
        data: json!({
            "company": company.as_str(),
            "converted_count": converted.len(),
            "failed_count": errors.len(),
            "converted": converted,
            "errors": errors,
        }),
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, Role};
    use bomcad_master::{CompanyRecord, ItemRecord, ListQuery, PlantRecord};
    use bomcad_ops::WorkOrderStatus as OpsWorkOrderStatus;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn caller_for(role: Role, is_agent: bool) -> MrpCaller {
        MrpCaller {
            actor: Actor {
                id: format!("user-{role:?}"),
                display_name: format!("User {role:?}"),
                roles: vec![role],
                allowed_companies: vec![],
                allowed_plants: vec![],
            },
            is_agent,
        }
    }

    fn conv_req(target: &str) -> ConvertPlannedOrderRequest {
        ConvertPlannedOrderRequest {
            company: Some("US01".into()),
            target: Some(target.into()),
            planning_date: Some("2026-12-14".into()),
            ..Default::default()
        }
    }

    fn seed_planned_orders_tenant(db: &TenantDb) {
        let co_rec: CompanyRecord = serde_json::from_value(json!({
            "company_code": "US01",
            "legal_name": "MRP RBAC Co",
            "business_profile": "enterprise_mfg",
            "base_currency": "USD"
        }))
        .expect("company");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &co_rec)?;
            for pid in ["P100", "P200"] {
                let pl: PlantRecord = serde_json::from_value(json!({
                    "plant_id": pid, "company": "US01", "name": pid,
                    "country_iso2": "US", "timezone": "America/Chicago", "calendar_code": "STD"
                }))
                .expect("plant");
                MasterStore::create(tx, &pl)?;
            }
            for (id, kind) in [("ASM-1", "manufactured"), ("BUY-1", "purchased")] {
                let it: ItemRecord = serde_json::from_value(json!({
                    "id": id, "company": "US01", "sku": id, "name": id, "kind": kind,
                    "base_unit": "ea", "standard_unit_cost_6dp": "20", "default_sell_price": "50",
                    "revision": "A"
                }))
                .expect("item");
                MasterStore::create(tx, &it)?;
            }
            Ok(())
        })
        .expect("seed planned orders tenant");
    }

    fn seed_plo(
        db: &TenantDb,
        id: &str,
        part: &str,
        kind: MasterPlannedOrderKind,
        start: NaiveDate,
        due: NaiveDate,
    ) {
        let rec = PlannedOrderRecord {
            id: id.into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("P100"),
            part_id: PartId::new(part),
            segment: None,
            kind,
            qty: Decimal::from(10),
            start_date: start,
            due_date: due,
            firmed: false,
            root_pegging_ref: None,
            source_plant: (kind == MasterPlannedOrderKind::Transfer).then(|| PlantId::new("P200")),
            status: PlannedOrderStatus::Planned,
            converted_ref: None,
        };
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &rec)?;
            Ok(())
        })
        .expect("seed planned order");
    }

    #[test]
    fn planned_order_mutations_enforce_planning_and_procurement_rbac() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        seed_planned_orders_tenant(&db);
        seed_plo(&db, "PLO-BUY-1", "BUY-1", MasterPlannedOrderKind::Buy, d(2026, 12, 14), d(2026, 12, 21));
        seed_plo(&db, "PLO-STO-1", "BUY-1", MasterPlannedOrderKind::Transfer, d(2026, 12, 14), d(2026, 12, 21));

        let sales = caller_for(Role::SalesRep, false);
        let buyer = caller_for(Role::Buyer, false);
        let planner = caller_for(Role::Planner, false);
        let agent = caller_for(Role::Agent, true);

        for blocked in [&sales, &buyer, &agent] {
            assert!(matches!(
                firm_planned_order(&db, blocked, "PLO-BUY-1", FirmPlannedOrderRequest::default()),
                Err(MrpError::Forbidden(_))
            ));
            assert!(matches!(
                unfirm_planned_order(&db, blocked, "PLO-BUY-1", FirmPlannedOrderRequest::default()),
                Err(MrpError::Forbidden(_))
            ));
            let split_req: SplitPlannedOrderRequest = serde_json::from_value(json!({
                "company": "US01", "planning_date": "2026-12-14", "split_qty": "4"
            }))
            .expect("split req");
            assert!(matches!(
                split_planned_order(&db, blocked, "PLO-BUY-1", split_req),
                Err(MrpError::Forbidden(_))
            ));
        }

        // SalesRep is rejected across PR, STO, and batch-convert.
        assert!(matches!(convert_planned_order(&db, &sales, "PLO-BUY-1", conv_req("pr")), Err(MrpError::Forbidden(_))));
        assert!(matches!(convert_planned_order(&db, &sales, "PLO-STO-1", conv_req("sto")), Err(MrpError::Forbidden(_))));
        let batch_req: BatchConvertPlannedOrdersRequest = serde_json::from_value(json!({
            "company": "US01", "planning_date": "2026-12-14",
            "conversions": [{ "planned_order_id": "PLO-BUY-1", "target": "pr" }]
        }))
        .expect("batch req");
        assert!(matches!(batch_convert_planned_orders(&db, &sales, batch_req), Err(MrpError::Forbidden(_))));

        // Planner can firm, unfirm, and convert STO; Buyer can convert PR.
        let firm_req = FirmPlannedOrderRequest {
            company: Some("US01".into()),
            planning_date: Some("2026-12-14".into()),
            ..Default::default()
        };
        firm_planned_order(&db, &planner, "PLO-BUY-1", firm_req).expect("planner firm");
        unfirm_planned_order(&db, &planner, "PLO-BUY-1", FirmPlannedOrderRequest {
            company: Some("US01".into()),
            ..Default::default()
        })
        .expect("planner unfirm");
        convert_planned_order(&db, &buyer, "PLO-BUY-1", conv_req("pr")).expect("buyer convert PR");
        let convert = || convert_planned_order(&db, &planner, "PLO-STO-1", conv_req("sto"));
        assert!(matches!(convert(), Err(MrpError::Validation(_))));
        let company = CompanyCode::new("US01");
        assert!(db.list_stos(&company, None, None).unwrap().is_empty());
        let policy = bomcad_ledger::inventory_service::build_tenant_ledger_policy(&db, &company, "test").unwrap();
        bomcad_ledger::LedgerService::post_movement(
            &db, &Actor::system_admin("warehouse"), &policy,
            bomcad_ledger::MovementRequest::goods_receipt_po(
                company.clone(), PlantId::new("P200"), StorageLocation::new("WH"),
                PartId::new("BUY-1"), Qty::new(Decimal::from(10), Unit::Ea), Decimal::ONE,
                d(2026, 12, 14), "PO-STOCK",
            ),
        ).unwrap();
        firm_planned_order(&db, &planner, "PLO-STO-1", FirmPlannedOrderRequest {
            company: Some("US01".into()), planning_date: Some("2026-12-14".into()),
            ..Default::default()
        }).unwrap();
        convert().expect("convert firm transfer without reserving it again");
        let report = plant_stock_report(&db, &planner.actor, &company, None).unwrap();
        assert_eq!(report.stock("BUY-1", "P200").outbound, Decimal::from(10));
    }

    #[test]
    fn convert_make_order_defaults_planned_and_guards_auto_release_missing_parts() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        seed_planned_orders_tenant(&db);
        let bom: BomRecord = serde_json::from_value(json!({
            "id": "BOM-ASM-1",
            "company": "US01",
            "plant_id": "P100",
            "parent_item_id": "ASM-1",
            "revision": "A",
            "base_qty": "1",
            "lines": [{ "component_item_id": "BUY-1", "qty_per": "2", "unit": "ea" }]
        }))
        .expect("bom");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &bom)?;
            Ok(())
        })
        .expect("seed bom");
        let planner = caller_for(Role::Planner, false);

        seed_plo(&db, "PLO-BAD-DATES", "ASM-1", MasterPlannedOrderKind::Make, d(2026, 12, 22), d(2026, 12, 14));
        let err = convert_planned_order(&db, &planner, "PLO-BAD-DATES", conv_req("wo"))
            .expect_err("invalid date span fails conversion");
        assert!(matches!(err, MrpError::Validation(_)), "got {err:?}");
        assert!(db.with_reader(|c| MasterStore::list::<WorkOrderRecord>(c, &ListQuery::default())).unwrap().items.is_empty());

        seed_plo(&db, "PLO-DEFAULT-MAKE", "ASM-1", MasterPlannedOrderKind::Make, d(2026, 12, 14), d(2026, 12, 21));
        let out = convert_planned_order(&db, &planner, "PLO-DEFAULT-MAKE", conv_req("wo"))
            .expect("default Make conversion creates Planned WO");
        let wo_id = out.data["converted_id"].as_str().expect("wo id");
        let stored_wo = db.with_reader(|c| MasterStore::get::<WorkOrderRecord>(c, wo_id)).unwrap().unwrap().data;
        assert_eq!(stored_wo.status, MasterWorkOrderStatus::Planned);
        let stored_plo = db.with_reader(|c| MasterStore::get::<PlannedOrderRecord>(c, "PLO-DEFAULT-MAKE")).unwrap().unwrap().data;
        assert_eq!(stored_plo.status, PlannedOrderStatus::Converted);
        let mut ops = OpsEngine::new("verify");
        ops.replay_orders_from_store(&db, Some(&co)).expect("replay ops");
        assert_eq!(ops.work_order(&WorkOrderId::new(wo_id)).unwrap().status, OpsWorkOrderStatus::Planned);

        seed_plo(&db, "PLO-SHORT-REL", "ASM-1", MasterPlannedOrderKind::Make, d(2026, 12, 14), d(2026, 12, 21));
        let mut auto_req = conv_req("wo");
        auto_req.auto_release = Some(true);
        let err = convert_planned_order(&db, &planner, "PLO-SHORT-REL", auto_req)
            .expect_err("auto_release with missing components fails before creating WO");
        assert!(matches!(err, MrpError::Conflict(ref m) if m.contains("MISSING_PARTS")), "got {err:?}");
        assert_eq!(db.with_reader(|c| MasterStore::list::<WorkOrderRecord>(c, &ListQuery::default())).unwrap().items.len(), 1);
        let short_plo = db.with_reader(|c| MasterStore::get::<PlannedOrderRecord>(c, "PLO-SHORT-REL")).unwrap().unwrap().data;
        assert_eq!(short_plo.status, PlannedOrderStatus::Planned);
        let mut ops_after_fail = OpsEngine::new("verify-fail");
        ops_after_fail.replay_orders_from_store(&db, Some(&co)).expect("replay ops");
        assert_eq!(ops_after_fail.work_orders().len(), 1);

        let mut override_req = conv_req("wo");
        override_req.auto_release = Some(true);
        override_req.allow_missing_parts_override = Some(true);
        override_req.override_reason = Some("Incoming PO arrives before kitting".into());
        let rel_out = convert_planned_order(&db, &planner, "PLO-SHORT-REL", override_req)
            .expect("auto_release with override succeeds");
        let rel_wo_id = rel_out.data["converted_id"].as_str().expect("released wo id");
        let rel_wo = db.with_reader(|c| MasterStore::get::<WorkOrderRecord>(c, rel_wo_id)).unwrap().unwrap().data;
        assert_eq!(rel_wo.status, MasterWorkOrderStatus::Released);
        let rel_plo = db.with_reader(|c| MasterStore::get::<PlannedOrderRecord>(c, "PLO-SHORT-REL")).unwrap().unwrap().data;
        assert_eq!(rel_plo.status, PlannedOrderStatus::Converted);
        let mut ops_rel = OpsEngine::new("verify-rel");
        ops_rel.replay_orders_from_store(&db, Some(&co)).expect("replay ops");
        assert_eq!(ops_rel.work_order(&WorkOrderId::new(rel_wo_id)).unwrap().status, OpsWorkOrderStatus::Released);
    }
}
