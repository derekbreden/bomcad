//! Work-order listing, creation, component editing, ATP availability, release, and job costing.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    CompanyCode, EventEnvelope, EventFilter, EventStore, InMemoryEventStore, PartId, Permission,
    PlantId, Qty, Revision, Unit, WbsId,
};
use bomcad_ledger::StockLedger;
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, default_plant_for_company, enforce_read, enforce_write,
    enforce_write_any, list_all_master, parse_date_opt, parse_decimal_opt, resolve_company_code,
};
use bomcad_master::{
    ExecutionOwnership, ItemKind, ItemRecord, LiveWorkOrderWipSnapshot, MasterStore,
    PurchaseOrderRecord, PurchaseOrderStatus, RoutingRecord, WorkOrderComponentRecord,
    WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::costing::compute_job_costing_sheet_with_quote;
use crate::service::materials::MaterialPlan;
use crate::service::op_snapshots::build_work_order_operation_snapshots;
use bomcad_ledger::inventory_service::build_tenant_ledger_policy;
use crate::engine::{CreateWorkOrderInput, OpsEngine};
use crate::routing::RoutingId;
use crate::service::hydration::{
    build_wo_components_from_bom_for_order, build_wo_reservations_from_bom_for_order,
    check_item_mmsta_block_db, ensure_wo_in_ops_on_store, hydrate_ops_engine,
    is_non_stock_po_line_category, map_ops_wo_status_to_master, resolve_real_routing_for_wo,
    resolve_wo_priority_and_rush,
};
use crate::service::{
    OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult, PERMS_WO_PLAN_OR_RELEASE,
};
use crate::work_order::{WorkOrder, WorkOrderId, WorkOrderStatus as OpsWorkOrderStatus};

fn default_true() -> bool {
    true
}

fn default_unit_ea() -> String {
    "ea".to_string()
}

#[derive(Debug, Default, Deserialize)]
pub struct ListWorkOrdersQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateWorkOrderBody {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "plant")]
    pub plant_id: Option<String>,
    #[serde(alias = "part_id")]
    pub item_id: String,
    #[serde(default)]
    pub revision: Option<String>,
    pub qty_ordered: FlexDec,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub bom_id: Option<String>,
    #[serde(default)]
    pub routing_id: Option<String>,
    #[serde(default)]
    pub cad_commit: Option<String>,
    #[serde(default)]
    pub quoted_total: Option<FlexDec>,
    #[serde(default = "default_true", alias = "release_immediately")]
    pub auto_release: bool,
    #[serde(default)]
    pub allow_missing_parts_override: bool,
    #[serde(default)]
    pub override_reason: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub is_rush: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct WorkOrderComponentInput {
    #[serde(alias = "item_id")]
    pub part_id: String,
    #[serde(default)]
    pub description: String,
    pub qty_required: FlexDec,
    #[serde(default)]
    pub qty_issued: Option<FlexDec>,
    #[serde(default = "default_unit_ea")]
    pub unit: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateWorkOrderComponentsBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub components: Option<Vec<WorkOrderComponentInput>>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub is_rush: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkOrderAvailabilityQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReleaseWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub allow_missing_parts_override: bool,
    #[serde(default)]
    pub override_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkOrderCostingQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub quoted_revenue: Option<String>,
    #[serde(default)]
    pub quoted_cost: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkOrderComponentAvailability {
    pub part_id: String,
    pub description: String,
    pub unit: String,
    pub qty_required: String,
    pub qty_issued: String,
    pub qty_remaining: String,
    pub on_hand: String,
    pub available: String,
    pub shortfall: String,
    pub is_available: bool,
    pub status: String,
    pub incoming_qty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_po_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_po_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkOrderAvailabilityReport {
    pub work_order_id: String,
    pub company: String,
    pub plant_id: String,
    pub status: String,
    pub all_available: bool,
    pub missing_count: usize,
    pub total_components: usize,
    pub components: Vec<WorkOrderComponentAvailability>,
    pub missing_parts: Vec<WorkOrderComponentAvailability>,
}

pub fn list_work_orders(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    query: &ListWorkOrdersQuery,
) -> OpsServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status_filter = query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ops = hydrate_ops_engine(db, &company, "ops-list")?;
    let policy = build_tenant_ledger_policy(db, &company, "ops-list")?;
    let ledger = StockLedger::project(db, &company)?;
    let materials = MaterialPlan::new(Some(&ops), &ledger, &policy);
    let master_wos = list_all_master::<WorkOrderRecord>(db, &company)?;
    let master_routings_vec = list_all_master::<RoutingRecord>(db, &company)?;
    let master_routings: BTreeMap<String, &RoutingRecord> = master_routings_vec
        .iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    let mut merged: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for rec in master_wos {
        if !caller
            .actor
            .can_access_scope(&rec.company, Some(&rec.plant_id))
        {
            continue;
        }
        if let Some(pl) = plant_filter
            && rec.plant_id.as_str() != pl
        {
            continue;
        }
        seen.insert(rec.id.clone());
        let ops_opt = ops.work_order(&WorkOrderId::new(&rec.id));
        let eff_status = ops_opt
            .map(|o| map_ops_wo_status_to_master(&ops, o))
            .unwrap_or(rec.status);
        if let Some(st) = status_filter
            && !eff_status.as_str().eq_ignore_ascii_case(st)
        {
            continue;
        }
        let mut row = serde_json::to_value(&rec).unwrap_or_else(|_| json!({}));
        if let Some(obj) = row.as_object_mut() {
            obj.insert("status".to_string(), json!(eff_status));
            obj.insert("start_date".to_string(), json!(rec.start_date.to_string()));
            obj.insert("due_date".to_string(), json!(rec.due_date.to_string()));
            obj.insert("priority".to_string(), json!(rec.priority));
            obj.insert("is_rush".to_string(), json!(rec.is_rush));
            obj.insert("components".to_string(), materials.components(
                &policy, &company, &rec.id, &rec.plant_id, rec.wbs_id.as_ref(), &rec.components,
            ));
            let op_snaps = build_work_order_operation_snapshots(
                &ops,
                ops_opt,
                &rec.id,
                rec.routing_id.as_deref(),
                rec.qty_ordered,
                &master_routings,
            );
            obj.insert("operations".to_string(), json!(op_snaps));
            if let Some(o) = ops_opt {
                obj.insert("ownership".to_string(), json!(o.ownership));
                obj.insert("transfers".to_string(), json!(o.transfers));
                obj.insert(
                    "qty_completed".to_string(),
                    json!(ops.received_qty(&o.id).to_string()),
                );
                obj.insert(
                    "qty_scrapped".to_string(),
                    json!(o.scrapped_qty.to_string()),
                );
                obj.insert(
                    "actual_material_cost".to_string(),
                    json!(o.wip_material_cost.to_string()),
                );
                obj.insert(
                    "actual_labor_cost".to_string(),
                    json!(o.wip_labor_cost.to_string()),
                );
                obj.insert(
                    "actual_overhead_cost".to_string(),
                    json!(o.wip_machine_cost.to_string()),
                );
                let actual_outside = rec.actual_outside_cost.max(ops.actual_outside_cost(&o.id));
                obj.insert(
                    "actual_outside_cost".to_string(),
                    json!(actual_outside.to_string()),
                );
                obj.insert(
                    "wip_balance".to_string(),
                    json!(o.wip_functional_balance.to_string()),
                );
                obj.insert("eco_hold".to_string(), json!(ops.eco_hold_for(&o.id)));
            }
        }
        merged.push(row);
    }

    for wo in ops.work_orders().values() {
        if seen.contains(wo.id.as_str()) {
            continue;
        }
        if !caller.actor.can_access_scope(&wo.company, Some(&wo.plant)) {
            continue;
        }
        if let Some(pl) = plant_filter
            && wo.plant.as_str() != pl
        {
            continue;
        }
        let st = map_ops_wo_status_to_master(&ops, wo);
        if let Some(sf) = status_filter
            && !st.as_str().eq_ignore_ascii_case(sf)
        {
            continue;
        }
        let ops_components: Vec<WorkOrderComponentRecord> = wo
            .reservations
            .iter()
            .map(|r| WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: r.part_id.clone(),
                description: r.part_id.as_str().to_string(),
                qty_required: r.required_qty.value,
                qty_issued: r.issued_qty,
                unit: r.required_qty.unit,
            })
            .collect();
        merged.push(json!({
            "id": wo.id.as_str(),
            "company": wo.company.as_str(),
            "plant_id": wo.plant.as_str(),
            "item_id": wo.part_id.as_str(),
            "revision": wo.revision.as_str(),
            "qty_ordered": wo.planned_qty.value.to_string(),
            "qty_completed": ops.received_qty(&wo.id).to_string(),
            "qty_scrapped": wo.scrapped_qty.to_string(),
            "start_date": wo.planned_start.to_string(),
            "due_date": wo.planned_due.to_string(),
            "routing_id": wo.routing_id.as_str(),
            "wbs_id": wo.wbs_id,
            "status": st,
            "priority": "normal",
            "is_rush": false,
            "components": materials.components(
                &policy, &company, wo.id.as_str(), &wo.plant, wo.wbs_id.as_ref(), &ops_components,
            ),
            "operations": build_work_order_operation_snapshots(
                &ops,
                Some(wo),
                wo.id.as_str(),
                Some(wo.routing_id.as_str()),
                wo.planned_qty.value,
                &master_routings,
            ),
            "ownership": wo.ownership,
            "transfers": wo.transfers,
            "actual_material_cost": wo.wip_material_cost.to_string(),
            "actual_labor_cost": wo.wip_labor_cost.to_string(),
            "actual_overhead_cost": wo.wip_machine_cost.to_string(),
            "actual_outside_cost": ops.actual_outside_cost(&wo.id).to_string(),
            "wip_balance": wo.wip_functional_balance.to_string(),
        }));
    }

    Ok(json!({
        "company": company.as_str(),
        "work_orders": merged,
    }))
}

/// Resolves work order start and due dates while tolerating local-evening requests where
/// the client's calendar day is one day behind UTC when `start_date` is omitted.
pub fn resolve_work_order_dates(
    start_date_raw: Option<&str>,
    due_date_raw: Option<&str>,
    utc_today: NaiveDate,
) -> OpsServiceResult<(NaiveDate, NaiveDate)> {
    let explicit_start = parse_date_opt(start_date_raw, "start_date")?;
    let explicit_due = parse_date_opt(due_date_raw, "due_date")?;
    let start_date = match (explicit_start, explicit_due) {
        (Some(start), _) => start,
        (None, Some(due)) if due == utc_today - chrono::Duration::days(1) => due,
        (None, _) => utc_today,
    };
    let due_date = explicit_due.unwrap_or(start_date + chrono::Duration::days(7));
    if due_date < start_date {
        return Err(OpsServiceError::Validation(
            "due_date cannot precede start_date".into(),
        ));
    }
    Ok((start_date, due_date))
}

pub fn create_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    req: CreateWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = match req
        .plant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write_any(lcaller, &company, Some(&plant), PERMS_WO_PLAN_OR_RELEASE)?;
    if req.auto_release {
        enforce_write(lcaller, &company, Some(&plant), Permission::ReleaseProduction)?;
    }

    let item_str = req.item_id.trim();
    if item_str.is_empty() {
        return Err(OpsServiceError::Validation(
            "item_id must not be empty".into(),
        ));
    }
    check_item_mmsta_block_db(db, item_str, plant.as_str(), "WO")?;
    let qty_ordered = req.qty_ordered.parse("qty_ordered")?;
    if qty_ordered <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "qty_ordered must be positive".into(),
        ));
    }
    let (start_date, due_date) = resolve_work_order_dates(
        req.start_date.as_deref(),
        req.due_date.as_deref(),
        Utc::now().date_naive(),
    )?;

    let part_id = PartId::new(item_str);
    let item_record = db.with_reader(|conn| {
        Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.map(|i| i.data))
    })?;
    let explicit_revision = req
        .revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new);
    let item_revision = item_record
        .as_ref()
        .and_then(|i| i.revision.as_ref())
        .filter(|r| !r.as_str().trim().is_empty())
        .cloned();
    let revision = explicit_revision
        .clone()
        .or(item_revision)
        .unwrap_or_else(|| Revision::new("A"));
    let item_std_cost = item_record
        .as_ref()
        .map(|i| i.standard_unit_cost_6dp)
        .filter(|c| *c > Decimal::ZERO);
    let currency = company_currency(db, &company)?;
    let quoted_total = match req.quoted_total {
        Some(v) => Some(v.parse("quoted_total")?),
        None => None,
    };

    let bom_rev_pref = explicit_revision.as_ref();
    let wo_components = build_wo_components_from_bom_for_order(
        db,
        &company,
        Some(&plant),
        &part_id,
        bom_rev_pref,
        req.bom_id.as_deref(),
        qty_ordered,
        start_date,
    )?;
    let reservations = build_wo_reservations_from_bom_for_order(
        db,
        &company,
        Some(&plant),
        &part_id,
        bom_rev_pref,
        req.bom_id.as_deref(),
        qty_ordered,
        start_date,
    )?;

    let (wo_priority, wo_is_rush) =
        resolve_wo_priority_and_rush(req.priority.as_deref(), req.is_rush, "normal", false);
    let wbs_id = req.wbs_id.clone().map(WbsId::new);
    let explicit_wo_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let override_reason = req
        .override_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let wo_id_str = match explicit_wo_id.clone() {
        Some(explicit) => explicit,
        None => {
            let seq = db.next_sequence(&format!("WO-{}", company.as_str()))?;
            format!("WO-{}-{seq:04}", start_date.format("%Y"))
        }
    };
    let wo_id = WorkOrderId::new(&wo_id_str);

    let (order, master_rec) = db.commit_from_snapshot(
        || -> OpsServiceResult<(WorkOrder, WorkOrderRecord, Vec<EventEnvelope>)> {
            let mut ops = hydrate_ops_engine(db, &company, "ops-wo")?;
            let candidate = WorkOrderRecord {
                id: wo_id_str.clone(),
                company: company.clone(),
                plant_id: plant.clone(),
                item_id: part_id.clone(),
                revision: revision.clone(),
                qty_ordered,
                qty_completed: Decimal::ZERO,
                qty_scrapped: Decimal::ZERO,
                qty_remake: Decimal::ZERO,
                sales_order_id: req.sales_order_id.clone(),
                wbs_id: wbs_id.clone(),
                bom_id: req.bom_id.clone(),
                routing_id: req.routing_id.clone(),
                start_date,
                due_date,
                status: MasterWorkOrderStatus::Planned,
                cad_commit: req.cad_commit.clone(),
                quoted_total,
                actual_material_cost: Decimal::ZERO,
                actual_labor_cost: Decimal::ZERO,
                actual_overhead_cost: Decimal::ZERO,
                actual_outside_cost: Decimal::ZERO,
                actual_scrap_cost: Decimal::ZERO,
                priority: wo_priority.clone(),
                is_rush: wo_is_rush,
                components: wo_components.clone(),
                ownership: ExecutionOwnership::Native,
            };

            if req.auto_release && !wo_components.is_empty() && !req.allow_missing_parts_override {
                let availability =
                    evaluate_work_order_availability(db, &company, &candidate, Some(&ops))?;
                if availability.missing_count > 0 {
                    let order_label = match explicit_wo_id.as_deref() {
                        Some(id) => format!("'{id}'"),
                        None => format!("for item '{}'", part_id.as_str()),
                    };
                    return Err(OpsServiceError::Unprocessable {
                        code: "MISSING_PARTS",
                        message: format!(
                            "Cannot release work order {}: {} component(s) are short of available stock. Create as Planned (auto_release: false) or confirm missing-parts override to release anyway.",
                            order_label, availability.missing_count
                        ),
                        details: Some(json!({
                            "all_available": false,
                            "missing_count": availability.missing_count,
                            "missing_parts": availability.missing_parts,
                            "components": availability.components,
                        })),
                    });
                }
            }

            let routing_id = resolve_real_routing_for_wo(
                db,
                &mut ops,
                &company,
                &plant,
                &part_id,
                &revision,
                req.routing_id.as_deref(),
                None,
            )?;

            let staged = InMemoryEventStore::fork_from(db)?;
            let start_seq = staged.latest_seq()?;
            let created = ops.create_work_order(
                &staged,
                caller.actor,
                CreateWorkOrderInput {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant: plant.clone(),
                    part_id: part_id.clone(),
                    revision: revision.clone(),
                    planned_qty: Qty::new(qty_ordered, Unit::Ea),
                    routing_id: routing_id.clone(),
                    wbs_id: wbs_id.clone(),
                    currency,
                    functional_currency: currency,
                    fx_rate: Decimal::ONE,
                    standard_unit_cost: item_std_cost,
                    planned_start: start_date,
                    planned_due: due_date,
                    git_commit: req.cad_commit.clone(),
                    reservations: reservations.clone(),
                },
            )?;

            let order = if req.auto_release {
                ops.release_work_order(&staged, caller.actor, &created.order.id, start_date)?
                    .order
            } else {
                created.order
            };

            if let Some(qt) = quoted_total
                && qt > Decimal::ZERO
            {
                let _ = ops.link_quoted_revenue(&staged, caller.actor, &order.id, qt, None, None);
            }

            let mut master_rec = candidate;
            master_rec.routing_id = Some(routing_id.as_str().to_string());
            master_rec.status = map_ops_wo_status_to_master(&ops, &order);

            let batch = staged.query(&EventFilter {
                since_seq: Some(start_seq),
                ..Default::default()
            })?;
            Ok((order, master_rec, batch))
        },
        |tx, (order, master_rec, batch)| {
            TenantDb::append_events_in_tx(tx, &batch)?;
            if let Some(existing) = MasterStore::get::<WorkOrderRecord>(tx, &master_rec.id)? {
                MasterStore::update(tx, &master_rec, existing.version)?;
            } else {
                MasterStore::create(tx, &master_rec)?;
            }
            Ok((order, master_rec))
        },
    )?;

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": order,
            "record": master_rec,
        }),
        json!({
            "kind": "wo.created",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "priority": master_rec.priority,
            "is_rush": master_rec.is_rush,
            "missing_parts_override": req.auto_release && req.allow_missing_parts_override,
            "override_reason": override_reason,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn update_work_order_components(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: UpdateWorkOrderComponentsBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    if caller.is_agent || !caller.actor.has_permission(Permission::ReleaseProduction) {
        return Err(OpsServiceError::Forbidden(
            "Updating work order components requires human ReleaseProduction permission".into(),
        ));
    }
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id_str))?
        .ok_or_else(|| OpsServiceError::NotFound(format!("work order '{wo_id_str}' not found")))?;
    if stored.data.company != company {
        return Err(OpsServiceError::NotFound(format!(
            "work order '{wo_id_str}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_write(
        lcaller,
        &company,
        Some(&stored.data.plant_id),
        Permission::ReleaseProduction,
    )?;

    let ops = hydrate_ops_engine(db, &company, "ops-wo-components")?;
    let eff_status = ops
        .work_order(&WorkOrderId::new(&stored.data.id))
        .map(|o| map_ops_wo_status_to_master(&ops, o))
        .unwrap_or(stored.data.status);
    if matches!(
        eff_status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) || matches!(
        stored.data.status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) {
        return Err(OpsServiceError::Validation(format!(
            "Work order '{}' cannot be edited because it is already {}.",
            stored.data.id,
            eff_status.as_str()
        )));
    }

    let components_replaced = req.components.is_some();
    let mut server_issued_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
    for c in &stored.data.components {
        *server_issued_by_part
            .entry(c.part_id.as_str().to_string())
            .or_insert(Decimal::ZERO) += c.qty_issued;
    }
    if let Some(ops_wo) = ops.work_order(&WorkOrderId::new(&stored.data.id)) {
        for r in &ops_wo.reservations {
            let entry = server_issued_by_part
                .entry(r.part_id.as_str().to_string())
                .or_insert(Decimal::ZERO);
            *entry = (*entry).max(r.issued_qty);
        }
    }

    let mut updated = stored.data;
    if let Some(raw_components) = req.components {
        let items = list_all_master::<ItemRecord>(db, &company)?;
        let item_names: BTreeMap<&str, String> = items
            .iter()
            .map(|i| {
                let label = if !i.name.trim().is_empty() {
                    i.name.trim().to_string()
                } else {
                    i.id.as_str().to_string()
                };
                (i.id.as_str(), label)
            })
            .collect();

        let mut validated: Vec<(String, String, Decimal, Unit)> =
            Vec::with_capacity(raw_components.len());
        let mut new_required_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
        for (idx, c) in raw_components.iter().enumerate() {
            let _ = &c.qty_issued;
            let pid = c.part_id.trim();
            if pid.is_empty() {
                return Err(OpsServiceError::Validation(format!(
                    "component line {} must specify a part_id",
                    idx + 1
                )));
            }
            let qty_required = c.qty_required.parse("qty_required")?;
            if qty_required <= Decimal::ZERO {
                return Err(OpsServiceError::Validation(format!(
                    "component '{pid}' qty_required must be positive"
                )));
            }
            let unit = Unit::parse(&c.unit)?;
            let description = if !c.description.trim().is_empty() {
                c.description.trim().to_string()
            } else {
                item_names
                    .get(pid)
                    .cloned()
                    .unwrap_or_else(|| pid.to_string())
            };
            *new_required_by_part
                .entry(pid.to_string())
                .or_insert(Decimal::ZERO) += qty_required;
            validated.push((pid.to_string(), description, qty_required, unit));
        }

        for (part_id, &server_issued) in &server_issued_by_part {
            if server_issued <= Decimal::ZERO {
                continue;
            }
            let Some(&new_required) = new_required_by_part.get(part_id) else {
                return Err(OpsServiceError::Validation(format!(
                    "Component '{part_id}' already has {} issued to work order '{}' and cannot be removed.",
                    server_issued.normalize(),
                    updated.id
                )));
            };
            if new_required < server_issued {
                return Err(OpsServiceError::Validation(format!(
                    "Component '{part_id}' required quantity ({}) cannot be reduced below the {} already issued to work order '{}'.",
                    new_required.normalize(),
                    server_issued.normalize(),
                    updated.id
                )));
            }
        }

        let mut remaining_issued = server_issued_by_part;
        let mut parsed = Vec::with_capacity(validated.len());
        for (pid, description, qty_required, unit) in validated {
            let qty_issued = match remaining_issued.get_mut(&pid) {
                Some(rem) if *rem > Decimal::ZERO => {
                    let take = (*rem).min(qty_required);
                    *rem -= take;
                    take
                }
                _ => Decimal::ZERO,
            };
            let qty_fixed = updated.components.iter()
                .find(|old| old.part_id.as_str() == pid && old.unit == unit)
                .map(|old| old.qty_fixed)
                .unwrap_or(Decimal::ZERO);
            if qty_fixed > qty_required {
                return Err(OpsServiceError::Validation(format!(
                    "{pid} requires at least {qty_fixed} per work order. Revise the BOM to change its fixed quantity."
                )));
            }
            parsed.push(WorkOrderComponentRecord {
                qty_fixed,
                part_id: PartId::new(pid),
                description,
                qty_required,
                qty_issued,
                unit,
            });
        }
        updated.components = parsed;
    }

    let (next_priority, next_rush) = resolve_wo_priority_and_rush(
        req.priority.as_deref(),
        req.is_rush,
        &updated.priority,
        updated.is_rush,
    );
    updated.priority = next_priority;
    updated.is_rush = next_rush;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        "ops-wo-components",
        "wo",
        &updated.id,
        "wo.components_updated",
        json!({
            "work_order_id": updated.id,
            "priority": updated.priority,
            "is_rush": updated.is_rush,
            "components_replaced": components_replaced,
            "component_count": updated.components.len(),
            "components": updated.components,
        }),
    );
    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &updated, stored.version)?;
        TenantDb::append_events_in_tx(tx, std::slice::from_ref(&ev))?;
        Ok(())
    })?;

    let mut wo_json = serde_json::to_value(&updated)
        .map_err(|e| OpsServiceError::Validation(format!("serializing work order: {e}")))?;
    if let Some(obj) = wo_json.as_object_mut() {
        obj.entry("components".to_string())
            .or_insert_with(|| json!([]));
    }
    Ok(OpsOutcome::with_event(
        json!({
            "work_order": wo_json,
            "record": updated,
        }),
        json!({
            "kind": "wo.components_updated",
            "company": company.as_str(),
            "work_order_id": updated.id,
            "priority": updated.priority,
            "is_rush": updated.is_rush,
            "actor": caller.actor.id,
        }),
    ))
}

struct ReplayedOpenPoLine {
    line_no: u32,
    part_id: String,
    ordered_qty: Decimal,
    received_qty: Decimal,
    expected_delivery: Option<NaiveDate>,
}

fn parse_dec_val(v: Option<&Value>) -> Decimal {
    let Some(val) = v else {
        return Decimal::ZERO;
    };
    if let Some(s) = val.as_str() {
        return s.trim().parse::<Decimal>().unwrap_or(Decimal::ZERO);
    }
    if let Some(i) = val.as_i64() {
        return Decimal::from(i);
    }
    if let Some(f) = val.as_f64() {
        return Decimal::try_from(f).unwrap_or(Decimal::ZERO);
    }
    Decimal::ZERO
}

fn parse_date_val(v: Option<&Value>) -> Option<NaiveDate> {
    v.and_then(Value::as_str)
        .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
}

/// Replays open EventStore-only PO lines for a single plant without depending on `bomcad-procure`.
fn replay_open_event_store_po_lines(
    db: &TenantDb,
    company: &CompanyCode,
    plant: &PlantId,
    seen_po_ids: &BTreeSet<String>,
) -> Vec<(String, String, Decimal, Option<NaiveDate>)> {
    let Ok(mut po_events) = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("po".to_string()),
        ..Default::default()
    }) else {
        return Vec::new();
    };
    po_events.sort_by(|a, b| {
        a.seq
            .unwrap_or(u64::MAX)
            .cmp(&b.seq.unwrap_or(u64::MAX))
            .then(a.occurred_at.cmp(&b.occurred_at))
            .then(a.id.cmp(&b.id))
    });

    let mut by_po: BTreeMap<String, Vec<EventEnvelope>> = BTreeMap::new();
    for ev in po_events {
        if !seen_po_ids.contains(&ev.aggregate_id) {
            by_po.entry(ev.aggregate_id.clone()).or_default().push(ev);
        }
    }

    let mut out = Vec::new();
    for (po_id, events) in by_po {
        let Some(drafted) = events.iter().find(|e| e.event_type == "po.drafted") else {
            continue;
        };
        let po_plant = drafted
            .payload
            .get("plant")
            .and_then(Value::as_str)
            .unwrap_or("");
        if po_plant != plant.as_str() {
            continue;
        }
        let mut lines: Vec<ReplayedOpenPoLine> = drafted
            .payload
            .get("lines")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| {
                        let line_no = l.get("line_no").and_then(Value::as_u64)? as u32;
                        let part_id = l.get("part_id").and_then(Value::as_str)?.to_string();
                        Some(ReplayedOpenPoLine {
                            line_no,
                            part_id,
                            ordered_qty: parse_dec_val(l.get("ordered_qty")),
                            received_qty: parse_dec_val(l.get("received_qty")),
                            expected_delivery: parse_date_val(l.get("expected_delivery")),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut approved = drafted
            .payload
            .get("approved_by")
            .and_then(Value::as_str)
            .is_some();
        let mut closed_or_cancelled = false;
        let mut seen_grs: BTreeSet<String> = BTreeSet::new();

        for ev in &events {
            match ev.event_type.as_str() {
                "po.approved" => approved = true,
                "po.cancelled" | "po.closed" => closed_or_cancelled = true,
                "po.rescheduled" => {
                    if let Some(arr) = ev.payload.get("reschedules").and_then(Value::as_array) {
                        for r in arr {
                            let Some(lno) = r.get("line_no").and_then(Value::as_u64) else {
                                continue;
                            };
                            let next_dt = parse_date_val(r.get("new_expected_delivery"));
                            if let Some(line) = lines.iter_mut().find(|l| u64::from(l.line_no) == lno)
                            {
                                line.expected_delivery = next_dt;
                            }
                        }
                    }
                }
                "po.updated" => {
                    if let Some(arr) = ev.payload.get("lines").and_then(Value::as_array) {
                        lines = arr
                            .iter()
                            .filter_map(|l| {
                                let line_no = l.get("line_no").and_then(Value::as_u64)? as u32;
                                let part_id = l.get("part_id").and_then(Value::as_str)?.to_string();
                                Some(ReplayedOpenPoLine {
                                    line_no,
                                    part_id,
                                    ordered_qty: parse_dec_val(l.get("ordered_qty")),
                                    received_qty: parse_dec_val(l.get("received_qty")),
                                    expected_delivery: parse_date_val(l.get("expected_delivery")),
                                })
                            })
                            .collect();
                    }
                }
                "po.received" => {
                    let gr_id = ev
                        .payload
                        .get("receipt")
                        .and_then(|r| r.get("gr_id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !gr_id.is_empty()
                        && seen_grs.insert(gr_id.to_string())
                        && let Some(arr) = ev
                            .payload
                            .get("receipt")
                            .and_then(|r| r.get("lines"))
                            .and_then(Value::as_array)
                    {
                        for gl in arr {
                            let Some(lno) = gl.get("po_line_no").and_then(Value::as_u64) else {
                                continue;
                            };
                            let add = parse_dec_val(gl.get("quantity_received"));
                            if let Some(line) = lines.iter_mut().find(|l| u64::from(l.line_no) == lno)
                            {
                                line.received_qty += add;
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if !approved || closed_or_cancelled {
            continue;
        }
        for line in lines {
            let open_qty = (line.ordered_qty - line.received_qty).max(Decimal::ZERO);
            if open_qty > Decimal::ZERO {
                out.push((po_id.clone(), line.part_id, open_qty, line.expected_delivery));
            }
        }
    }
    out
}

pub fn evaluate_work_order_availability(
    db: &TenantDb,
    company: &CompanyCode,
    wo: &WorkOrderRecord,
    ops: Option<&OpsEngine>,
) -> OpsServiceResult<WorkOrderAvailabilityReport> {
    let items = list_all_master::<ItemRecord>(db, company)?;
    let item_by_id: BTreeMap<&str, &ItemRecord> = items.iter().map(|i| (i.id.as_str(), i)).collect();

    let components: Vec<WorkOrderComponentRecord> = if !wo.components.is_empty() {
        wo.components.clone()
    } else if let Some(ops_wo) = ops.and_then(|o| o.work_order(&WorkOrderId::new(&wo.id)))
        && !ops_wo.reservations.is_empty()
    {
        ops_wo
            .reservations
            .iter()
            .map(|r| {
                let desc = item_by_id
                    .get(r.part_id.as_str())
                    .map(|i| {
                        if !i.name.trim().is_empty() {
                            i.name.clone()
                        } else {
                            i.id.as_str().to_string()
                        }
                    })
                    .unwrap_or_else(|| r.part_id.as_str().to_string());
                WorkOrderComponentRecord {
                    qty_fixed: Decimal::ZERO,
                    part_id: r.part_id.clone(),
                    description: desc,
                    qty_required: r.required_qty.value,
                    qty_issued: r.issued_qty,
                    unit: r.required_qty.unit,
                }
            })
            .collect()
    } else {
        build_wo_components_from_bom_for_order(
            db,
            company,
            Some(&wo.plant_id),
            &wo.item_id,
            Some(&wo.revision),
            wo.bom_id.as_deref(),
            wo.qty_ordered,
            wo.start_date,
        )?
    };

    let ledger = StockLedger::project(db, company)?;

    let policy = build_tenant_ledger_policy(db, company, "ops-availability")?;
    let materials = MaterialPlan::new(ops, &ledger, &policy);
    let master_pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    let mut incoming_qty_by_part: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut earliest_po_by_part: BTreeMap<String, (Option<NaiveDate>, String)> = BTreeMap::new();
    let mut seen_po_ids: BTreeSet<String> = BTreeSet::new();

    let mut record_open_po_supply =
        |part_key: &str, open_qty: Decimal, arrival: Option<NaiveDate>, po_id: &str| {
            if open_qty <= Decimal::ZERO {
                return;
            }
            *incoming_qty_by_part
                .entry(part_key.to_string())
                .or_insert(Decimal::ZERO) += open_qty;
            match earliest_po_by_part.get_mut(part_key) {
                None => {
                    earliest_po_by_part.insert(part_key.to_string(), (arrival, po_id.to_string()));
                }
                Some((cur_date, cur_id)) => {
                    let is_earlier = match (*cur_date, arrival) {
                        (None, Some(_)) => true,
                        (Some(c), Some(n)) => n < c || (n == c && po_id < cur_id.as_str()),
                        (None, None) => po_id < cur_id.as_str(),
                        (Some(_), None) => false,
                    };
                    if is_earlier {
                        *cur_date = arrival;
                        *cur_id = po_id.to_string();
                    }
                }
            }
        };

    for po in &master_pos {
        seen_po_ids.insert(po.id.clone());
        if po.plant_id != wo.plant_id {
            continue;
        }
        if !matches!(
            po.status,
            PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
        ) {
            continue;
        }
        for line in &po.lines {
            if is_non_stock_po_line_category(&line.item_category) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            let arrival = line
                .vendor_confirmed_date
                .or(line.vendor_promise_date)
                .or(po.vendor_confirmed_date)
                .or(po.expected_date);
            record_open_po_supply(line.item_id.as_str(), open_qty, arrival, &po.id);
        }
    }

    for (po_id, part_id, open_qty, arrival) in
        replay_open_event_store_po_lines(db, company, &wo.plant_id, &seen_po_ids)
    {
        record_open_po_supply(&part_id, open_qty, arrival, &po_id);
    }

    let mut comp_rows = Vec::with_capacity(components.len());
    let mut missing_parts = Vec::new();
    for comp in &components {
        let remaining = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
        let is_non_inv = item_by_id
            .get(comp.part_id.as_str())
            .is_some_and(|it| matches!(it.kind, ItemKind::Service | ItemKind::NonInventory));
        let summary = ledger.summary_filtered(&comp.part_id, Some(&wo.plant_id), None);
        let on_hand = summary.total_on_hand;
        let (available, _, _) = materials.in_unit(
            &policy, company, &wo.id, &wo.plant_id, &comp.part_id, wo.wbs_id.as_ref(), comp.unit,
        );
        let shortfall = if is_non_inv || remaining <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            (remaining - available).max(Decimal::ZERO)
        };
        let is_available = shortfall <= Decimal::ZERO;
        let status = if is_available {
            "available"
        } else if available > Decimal::ZERO {
            "partial"
        } else {
            "short"
        };
        let incoming_qty = incoming_qty_by_part
            .get(comp.part_id.as_str())
            .copied()
            .unwrap_or(Decimal::ZERO);
        let (next_po_date, next_po_id) = match earliest_po_by_part.get(comp.part_id.as_str()) {
            Some((dt, pid)) => (*dt, Some(pid.clone())),
            None => (None, None),
        };
        let row = WorkOrderComponentAvailability {
            part_id: comp.part_id.as_str().to_string(),
            description: comp.description.clone(),
            unit: comp.unit.to_string(),
            qty_required: comp.qty_required.normalize().to_string(),
            qty_issued: comp.qty_issued.normalize().to_string(),
            qty_remaining: remaining.normalize().to_string(),
            on_hand: on_hand.normalize().to_string(),
            available: available.normalize().to_string(),
            shortfall: shortfall.normalize().to_string(),
            is_available,
            status: status.to_string(),
            incoming_qty: incoming_qty.normalize().to_string(),
            next_po_id,
            next_po_date,
        };
        if !is_available {
            missing_parts.push(row.clone());
        }
        comp_rows.push(row);
    }

    let missing_count = missing_parts.len();
    Ok(WorkOrderAvailabilityReport {
        work_order_id: wo.id.clone(),
        company: company.as_str().to_string(),
        plant_id: wo.plant_id.as_str().to_string(),
        status: wo.status.as_str().to_string(),
        all_available: missing_count == 0,
        missing_count,
        total_components: comp_rows.len(),
        components: comp_rows,
        missing_parts,
    })
}

fn load_wo_record_or_ops_snapshot(
    db: &TenantDb,
    ops: &OpsEngine,
    company: &CompanyCode,
    wo_id_str: &str,
) -> OpsServiceResult<(WorkOrderRecord, Option<u64>)> {
    if let Some(stored) = db.with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id_str))? {
        if &stored.data.company != company {
            return Err(OpsServiceError::NotFound(format!(
                "work order '{wo_id_str}' not found in company '{}'",
                company.as_str()
            )));
        }
        return Ok((stored.data, Some(stored.version)));
    }
    if let Some(order) = ops.work_order(&WorkOrderId::new(wo_id_str)) {
        if &order.company != company {
            return Err(OpsServiceError::NotFound(format!(
                "work order '{wo_id_str}' not found in company '{}'",
                company.as_str()
            )));
        }
        let rec = WorkOrderRecord {
            id: order.id.0.clone(),
            company: order.company.clone(),
            plant_id: order.plant.clone(),
            item_id: order.part_id.clone(),
            revision: order.revision.clone(),
            qty_ordered: order.planned_qty.value,
            qty_completed: order.completed_qty,
            qty_scrapped: order.scrapped_qty,
            qty_remake: ops.qty_remake(&order.id),
            sales_order_id: None,
            wbs_id: order.wbs_id.clone(),
            bom_id: None,
            routing_id: Some(order.routing_id.as_str().to_string()),
            start_date: order.planned_start,
            due_date: order.planned_due,
            status: map_ops_wo_status_to_master(ops, order),
            cad_commit: order.git_commit.clone(),
            quoted_total: None,
            actual_material_cost: order.wip_material_cost,
            actual_labor_cost: order.wip_labor_cost,
            actual_overhead_cost: order.wip_machine_cost,
            actual_outside_cost: ops.actual_outside_cost(&order.id),
            actual_scrap_cost: order.wip_scrapped_cost,
            priority: "normal".to_string(),
            is_rush: false,
            components: Vec::new(),
            ownership: order.ownership.clone(),
        };
        return Ok((rec, None));
    }
    Err(OpsServiceError::NotFound(format!(
        "work order '{wo_id_str}' not found"
    )))
}

pub fn get_work_order_availability(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    query: &WorkOrderAvailabilityQuery,
) -> OpsServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let ops = hydrate_ops_engine(db, &company, "ops-availability")?;
    let (wo_rec, _) = load_wo_record_or_ops_snapshot(db, &ops, &company, wo_id_str)?;
    if !caller
        .actor
        .can_access_scope(&wo_rec.company, Some(&wo_rec.plant_id))
    {
        return Err(OpsServiceError::Forbidden(
            "work order is outside caller scope".into(),
        ));
    }

    let report = evaluate_work_order_availability(db, &company, &wo_rec, Some(&ops))?;
    Ok(serde_json::to_value(report).unwrap_or(Value::Null))
}

pub fn release_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: ReleaseWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let release_date = parse_date_opt(req.release_date.as_deref(), "release_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let override_reason = req
        .override_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let (released_order, wo_rec, updated_availability, missing_parts_override) =
        db.commit_from_snapshot(
            || -> OpsServiceResult<(
                WorkOrder,
                WorkOrderRecord,
                Option<u64>,
                WorkOrderAvailabilityReport,
                bool,
                Vec<EventEnvelope>,
            )> {
                let mut ops = hydrate_ops_engine(db, &company, "ops-release")?;
                let (mut wo_rec, master_ver_opt) =
                    load_wo_record_or_ops_snapshot(db, &ops, &company, wo_id_str)?;
                enforce_write_any(
                    lcaller,
                    &wo_rec.company,
                    Some(&wo_rec.plant_id),
                    PERMS_WO_PLAN_OR_RELEASE,
                )?;

                let ops_status = ops
                    .work_order(&wo_id)
                    .map(|o| map_ops_wo_status_to_master(&ops, o));
                let eff_status = ops_status.unwrap_or(wo_rec.status);
                if eff_status != MasterWorkOrderStatus::Planned
                    || wo_rec.status != MasterWorkOrderStatus::Planned
                {
                    let current = if eff_status != MasterWorkOrderStatus::Planned {
                        eff_status
                    } else {
                        wo_rec.status
                    };
                    return Err(OpsServiceError::Validation(format!(
                        "Work order '{}' cannot be released because its current status is '{}'. Only planned work orders can be released.",
                        wo_rec.id,
                        current.as_str()
                    )));
                }

                check_item_mmsta_block_db(
                    db,
                    wo_rec.item_id.as_str(),
                    wo_rec.plant_id.as_str(),
                    "WO",
                )?;

                let availability =
                    evaluate_work_order_availability(db, &company, &wo_rec, Some(&ops))?;
                if availability.missing_count > 0 && !req.allow_missing_parts_override {
                    return Err(OpsServiceError::Unprocessable {
                        code: "MISSING_PARTS",
                        message: format!(
                            "Cannot release work order '{}': {} component(s) are short of available stock. Receive incoming supply or confirm missing-parts override to release anyway.",
                            wo_rec.id, availability.missing_count
                        ),
                        details: Some(json!({
                            "work_order_id": wo_rec.id,
                            "all_available": false,
                            "missing_count": availability.missing_count,
                            "missing_parts": availability.missing_parts,
                            "components": availability.components,
                        })),
                    });
                }

                let staged = InMemoryEventStore::fork_from(db)?;
                let start_seq = staged.latest_seq()?;
                let _ = ensure_wo_in_ops_on_store(
                    db,
                    &staged,
                    &mut ops,
                    caller.actor,
                    &company,
                    &wo_id,
                    None,
                    false,
                )?;
                let out = ops.release_work_order(&staged, caller.actor, &wo_id, release_date)?;
                wo_rec.status = MasterWorkOrderStatus::Released;

                let missing_parts_override =
                    availability.missing_count > 0 && req.allow_missing_parts_override;
                let mut updated_availability = availability;
                updated_availability.status = MasterWorkOrderStatus::Released.as_str().to_string();

                let batch = staged.query(&EventFilter {
                    since_seq: Some(start_seq),
                    ..Default::default()
                })?;
                Ok((
                    out.order,
                    wo_rec,
                    master_ver_opt,
                    updated_availability,
                    missing_parts_override,
                    batch,
                ))
            },
            |tx,
             (
                released_order,
                wo_rec,
                master_ver_opt,
                updated_availability,
                missing_parts_override,
                batch,
            )| {
                TenantDb::append_events_in_tx(tx, &batch)?;
                if let Some(ver) = master_ver_opt {
                    MasterStore::update(tx, &wo_rec, ver)?;
                }
                Ok((
                    released_order,
                    wo_rec,
                    updated_availability,
                    missing_parts_override,
                ))
            },
        )?;

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": released_order,
            "record": wo_rec,
            "availability": updated_availability,
            "missing_parts_override": missing_parts_override,
        }),
        json!({
            "kind": "wo.released",
            "company": company.as_str(),
            "work_order_id": wo_rec.id,
            "release_date": release_date.to_string(),
            "missing_parts_override": missing_parts_override,
            "override_reason": override_reason,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn get_work_order_costing(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    query: &WorkOrderCostingQuery,
) -> OpsServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let wo_id = WorkOrderId::new(wo_id_str);
    let ops = hydrate_ops_engine(db, &company, "ops-costing")?;

    let quoted_rev_override = parse_decimal_opt(query.quoted_revenue.as_deref(), "quoted_revenue")?;
    let quoted_cost_override = parse_decimal_opt(query.quoted_cost.as_deref(), "quoted_cost")?;

    let master_wo = db.with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id_str))?;

    let wo = if let Some(order) = ops.work_order(&wo_id) {
        order.clone()
    } else if let Some(stored) = master_wo.as_ref() {
        let rec = &stored.data;
        let currency = company_currency(db, &rec.company)?;
        WorkOrder {
            id: wo_id,
            company: rec.company.clone(),
            plant: rec.plant_id.clone(),
            part_id: rec.item_id.clone(),
            revision: rec.revision.clone(),
            planned_qty: Qty::new(rec.qty_ordered, Unit::Ea),
            completed_qty: rec.qty_completed,
            scrapped_qty: rec.qty_scrapped,
            status: OpsWorkOrderStatus::Released,
            routing_id: RoutingId::new(
                rec.routing_id
                    .clone()
                    .unwrap_or_else(|| format!("RT-{}", rec.item_id.as_str())),
            ),
            wbs_id: rec.wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::ZERO,
            planned_start: rec.start_date,
            planned_due: rec.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: rec.cad_commit.clone(),
            reservations: Vec::new(),
            confirmations: Vec::new(),
            transfers: Vec::new(),
            ownership: rec.ownership.clone(),
            wip_material_cost: rec.actual_material_cost,
            wip_labor_cost: rec.actual_labor_cost,
            wip_machine_cost: rec.actual_overhead_cost,
            wip_scrapped_cost: rec.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: rec.actual_material_cost
                + rec.actual_labor_cost
                + rec.actual_overhead_cost
                + rec.actual_outside_cost,
        }
    } else {
        return Err(OpsServiceError::NotFound(format!(
            "work order '{wo_id_str}' not found"
        )));
    };

    if !caller.actor.can_access_scope(&wo.company, Some(&wo.plant)) {
        return Err(OpsServiceError::Forbidden(
            "work order is outside caller scope".into(),
        ));
    }

    let effective_quoted_rev =
        quoted_rev_override.or_else(|| master_wo.as_ref().and_then(|m| m.data.quoted_total));

    let sheet =
        compute_job_costing_sheet_with_quote(&wo, db, effective_quoted_rev, quoted_cost_override)?;
    Ok(serde_json::to_value(sheet).unwrap_or(Value::Null))
}

/// Projects live operations WIP state for a work order so master-data mutations cannot bypass
/// shop-floor kitting, completion, or WIP cost controls.
pub fn load_live_work_order_wip_snapshot(
    db: &TenantDb,
    company: &CompanyCode,
    wo_id: &str,
) -> Option<LiveWorkOrderWipSnapshot> {
    let mut ops = OpsEngine::new("master-wo-guard");
    if ops.replay_orders_from_store(db, Some(company)).is_err() {
        return None;
    }
    let op = ops.work_order(&WorkOrderId::new(wo_id))?;
    let mut issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    for res in &op.reservations {
        if res.issued_qty > Decimal::ZERO {
            *issued_by_part
                .entry(res.part_id.clone())
                .or_insert(Decimal::ZERO) += res.issued_qty;
        }
    }
    let has_wip_cost = op.wip_material_cost != Decimal::ZERO
        || op.wip_labor_cost != Decimal::ZERO
        || op.wip_machine_cost != Decimal::ZERO
        || op.wip_scrapped_cost != Decimal::ZERO
        || ops.non_stock_wip_cost(&op.id) != Decimal::ZERO
        || op.wip_functional_balance != Decimal::ZERO
        || op.current_wip_balance() != Decimal::ZERO;
    Some(LiveWorkOrderWipSnapshot {
        is_terminal: matches!(
            op.status,
            OpsWorkOrderStatus::Completed | OpsWorkOrderStatus::Closed
        ),
        is_active: matches!(
            op.status,
            OpsWorkOrderStatus::Released
                | OpsWorkOrderStatus::Kitted
                | OpsWorkOrderStatus::InProgress
        ),
        completed_qty: op.completed_qty,
        issued_by_part,
        has_wip_cost,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, Currency, StorageLocation};
    use bomcad_ledger::inventory_service::build_tenant_ledger_policy;
    use bomcad_ledger::{LedgerService, MovementRequest};
    use bomcad_master::{
        BomLineRecord, BomRecord, BusinessProfile, CompanyRecord, PlantRecord, PostalAddress,
    };

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn line(part: &str, qty: i64, is_phantom: bool) -> BomLineRecord {
        BomLineRecord {
            component_item_id: PartId::new(part),
            qty_per: Decimal::from(qty),
            unit: Unit::Ea,
            fixed_qty: false,
            component_scrap_pct: Decimal::ZERO,
            is_phantom,
            operation_seq: Some(10),
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }
    }

    fn item(co: &CompanyCode, id: &str, kind: ItemKind, rev: Option<&str>) -> ItemRecord {
        ItemRecord {
            id: PartId::new(id),
            company: co.clone(),
            sku: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            kind,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: Decimal::from(10),
            default_sell_price: Decimal::from(25),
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
            revision: rev.map(Revision::new),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        }
    }

    fn seed_wo_tenant(db: &TenantDb, co: &CompanyCode) {
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Ops Test Co".into(),
                    business_profile: BusinessProfile::EnterpriseMfg,
                    base_currency: Currency::USD,
                    fiscal_year_start_month: 1,
                    tax_id: String::new(),
                    street: String::new(),
                    city: String::new(),
                    state: String::new(),
                    postal_code: String::new(),
                    country_iso2: "US".into(),
                    phone: None,
                    email: None,
                    website: None,
                    remit_to_note: None,
                    logo_base64: None,
                    show_barcode: false,
                    multi_entity_group_id: None,
                },
            )?;
            for pid in ["P100", "P200"] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: co.clone(),
                        name: pid.into(),
                        address: PostalAddress::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            for rec in [
                item(co, "ASM-MAIN", ItemKind::Manufactured, Some("B")),
                item(co, "PH-SUB", ItemKind::Phantom, Some("A")),
                item(co, "LEAF-A", ItemKind::Purchased, Some("A")),
                item(co, "LEAF-B", ItemKind::Purchased, Some("A")),
                item(co, "LEAF-P200", ItemKind::Purchased, Some("A")),
            ] {
                MasterStore::create(tx, &rec)?;
            }
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-MAIN-P100-A".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P100"),
                    parent_item_id: PartId::new("ASM-MAIN"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("LEAF-A", 2, false)],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-MAIN-P100-B".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P100"),
                    parent_item_id: PartId::new("ASM-MAIN"),
                    revision: Revision::new("B"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("PH-SUB", 2, true)],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-PH-SUB-P100".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P100"),
                    parent_item_id: PartId::new("PH-SUB"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("LEAF-B", 3, false)],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-MAIN-P200-B".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P200"),
                    parent_item_id: PartId::new("ASM-MAIN"),
                    revision: Revision::new("B"),
                    alt_bom: "01".into(),
                    valid_from: Some(d(2026, 1, 1)),
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![line("LEAF-P200", 4, false)],
                },
            )?;
            Ok(())
        })
        .expect("seed work order tenant");
    }

    #[test]
    fn create_work_order_explodes_plant_revision_phantoms_and_checks_missing_parts() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        seed_wo_tenant(&db, &co);
        let admin = Actor::system_admin("planner");
        let caller = OpsCaller {
            actor: &admin,
            is_agent: false,
        };

        // Auto-release without stock fails with MISSING_PARTS and writes no work order.
        let blocked_req: CreateWorkOrderBody = serde_json::from_value(json!({
            "id": "WO-BLOCKED",
            "company": "US01",
            "plant_id": "P100",
            "item_id": "ASM-MAIN",
            "qty_ordered": "3",
            "start_date": "2026-12-14",
            "due_date": "2026-12-20",
            "auto_release": true
        }))
        .expect("deserialize request");
        let err = create_work_order(&db, caller, blocked_req)
            .expect_err("shortage must block auto_release");
        match err {
            OpsServiceError::Unprocessable { code, details, .. } => {
                assert_eq!(code, "MISSING_PARTS");
                let det = details.expect("shortage details");
                assert_eq!(det["missing_count"], 1);
                assert_eq!(det["missing_parts"][0]["part_id"], "LEAF-B");
                assert_eq!(det["missing_parts"][0]["qty_required"], "18");
            }
            other => panic!("expected MISSING_PARTS unprocessable error, got {other:?}"),
        }
        let persisted = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-BLOCKED"))
            .expect("read master");
        assert!(persisted.is_none());

        // Explicit Rev A overrides Item Master Rev B and creates Planned without stock.
        let rev_a_req: CreateWorkOrderBody = serde_json::from_value(json!({
            "id": "WO-REV-A",
            "company": "US01",
            "plant_id": "P100",
            "item_id": "ASM-MAIN",
            "revision": "A",
            "qty_ordered": "4",
            "start_date": "2026-12-14",
            "due_date": "2026-12-20",
            "auto_release": false
        }))
        .expect("deserialize rev A request");
        let rev_a_out = create_work_order(&db, caller, rev_a_req).expect("create rev A WO");
        assert_eq!(rev_a_out.data["record"]["status"], "planned");
        assert_eq!(rev_a_out.data["record"]["revision"], "A");
        assert_eq!(rev_a_out.data["record"]["components"][0]["part_id"], "LEAF-A");
        assert_eq!(rev_a_out.data["record"]["components"][0]["qty_required"], "8");

        // Explicit override permits auto_release on P200 plant BOM despite zero stock.
        let override_req: CreateWorkOrderBody = serde_json::from_value(json!({
            "id": "WO-P200-OVR",
            "company": "US01",
            "plant_id": "P200",
            "item_id": "ASM-MAIN",
            "qty_ordered": "2",
            "start_date": "2026-12-14",
            "due_date": "2026-12-20",
            "auto_release": true,
            "allow_missing_parts_override": true
        }))
        .expect("deserialize override request");
        let ovr_out = create_work_order(&db, caller, override_req).expect("override auto_release");
        assert_eq!(ovr_out.data["record"]["status"], "released");
        assert_eq!(ovr_out.data["record"]["components"][0]["part_id"], "LEAF-P200");
        assert_eq!(ovr_out.data["record"]["components"][0]["qty_required"], "8");

        // Receiving LEAF-B stock allows immediate auto_release on P100 Rev B phantom BOM.
        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("ledger policy");
        let receipt = MovementRequest::goods_receipt_po(
            co.clone(),
            PlantId::new("P100"),
            StorageLocation::new("WH-MKE"),
            PartId::new("LEAF-B"),
            Qty::new(Decimal::from(25), Unit::Ea),
            Decimal::from(10),
            d(2026, 12, 14),
            "PO-LEAF-B",
        );
        LedgerService::post_movement(&db, &admin, &policy, receipt).expect("seed LEAF-B stock");

        let ok_req: CreateWorkOrderBody = serde_json::from_value(json!({
            "id": "WO-BLOCKED",
            "company": "US01",
            "plant_id": "P100",
            "item_id": "ASM-MAIN",
            "qty_ordered": "3",
            "start_date": "2026-12-14",
            "due_date": "2026-12-20",
            "auto_release": true
        }))
        .expect("deserialize stocked request");
        let ok_out = create_work_order(&db, caller, ok_req).expect("auto_release with stock");
        assert_eq!(ok_out.data["record"]["status"], "released");
        assert_eq!(ok_out.data["record"]["components"][0]["part_id"], "LEAF-B");
        assert_eq!(ok_out.data["record"]["components"][0]["qty_required"], "18");
    }

    #[test]
    fn evening_utc_rollover_accepts_local_today_due_date() {
        let utc_tomorrow = d(2026, 12, 20);
        let (start, due) = resolve_work_order_dates(None, Some("2026-12-19"), utc_tomorrow)
            .expect("local today one day behind UTC should be accepted when start_date is omitted");
        assert_eq!(start, d(2026, 12, 19));
        assert_eq!(due, d(2026, 12, 19));

        let (exp_start, exp_due) =
            resolve_work_order_dates(Some("2026-12-19"), Some("2026-12-19"), utc_tomorrow)
                .expect("explicit local start_date matching due_date should succeed");
        assert_eq!(exp_start, d(2026, 12, 19));
        assert_eq!(exp_due, d(2026, 12, 19));

        let explicit_err =
            resolve_work_order_dates(Some("2026-12-20"), Some("2026-12-19"), utc_tomorrow)
                .expect_err("explicit due_date before start_date should still fail");
        assert!(explicit_err.to_string().contains("due_date cannot precede start_date"));

        let stale_err = resolve_work_order_dates(None, Some("2026-12-17"), utc_tomorrow)
            .expect_err("due_date multiple days before UTC today should fail");
        assert!(stale_err.to_string().contains("due_date cannot precede start_date"));
    }
}
