//! Make-to-order work-order release from configured sales order lines and open work-order splitting.

use bomcad_erp_core::{EventEnvelope, EventStore, PartId, Permission, Qty, Revision, Unit};
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, enforce_write, parse_date_opt, resolve_company_code,
};
use bomcad_master::{
    ItemRecord, MasterStore, SalesOrderRecord, WorkOrderComponentRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::engine::CreateWorkOrderInput;
use crate::service::hydration::{
    build_wo_components_and_reservations_from_configured_bom, build_wo_components_from_bom,
    build_wo_reservations_from_bom, build_wo_reservations_from_components_for_plant,
    check_item_mmsta_block_db, hydrate_ops_engine, map_ops_wo_status_to_master,
    register_configured_routing_for_wo, resolve_real_routing_for_wo, resolve_wo_priority_and_rush,
};
use crate::service::{OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult};
use crate::work_order::WorkOrderId;

#[derive(Debug, Default, Deserialize)]
pub struct ReleaseMtoWoBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub auto_release: Option<bool>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub is_rush: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct SplitWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    pub split_qty: FlexDec,
    #[serde(default, alias = "priority")]
    pub new_priority: Option<String>,
    #[serde(default, alias = "is_rush")]
    pub new_is_rush: Option<bool>,
    #[serde(default, alias = "due_date")]
    pub new_due_date: Option<String>,
    #[serde(default)]
    pub new_start_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

pub fn release_mto_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    so_id: &str,
    line_no: u32,
    req: ReleaseMtoWoBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let so_stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))?
        .ok_or_else(|| OpsServiceError::NotFound(format!("sales order '{so_id}' not found")))?;
    let so = so_stored.data;
    if so.company != company {
        return Err(OpsServiceError::NotFound(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }

    let can_release = enforce_write(
        lcaller,
        &company,
        Some(&so.plant_id),
        Permission::ReleaseProduction,
    )
    .is_ok();
    if !can_release {
        enforce_write(lcaller, &company, Some(&so.plant_id), Permission::WriteSales)?;
    }

    let line = so
        .lines
        .iter()
        .find(|l| l.line_no == line_no)
        .ok_or_else(|| {
            OpsServiceError::NotFound(format!("Line {line_no} not found on sales order '{so_id}'"))
        })?;

    let configured_sku_opt = line
        .configured_sku
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !line.is_configured_mto && configured_sku_opt.is_none() {
        return Err(OpsServiceError::Validation(format!(
            "Sales order '{}' line {} is not a configured MTO line.",
            so.id, line_no
        )));
    }

    let part_id_str = configured_sku_opt.unwrap_or_else(|| line.item_id.as_str());
    let part_id = PartId::new(part_id_str);
    check_item_mmsta_block_db(db, part_id.as_str(), so.plant_id.as_str(), "WO")?;

    let today = Utc::now().date_naive();
    let start_date = parse_date_opt(req.start_date.as_deref(), "start_date")?.unwrap_or(today);
    let raw_due = parse_date_opt(req.due_date.as_deref(), "due_date")?
        .or(line.requested_date)
        .or(so.requested_date)
        .unwrap_or(start_date + chrono::Duration::days(14));
    let due_date = raw_due.max(start_date);

    let wo_seq = db.next_sequence(&format!("WO-{}", company.as_str()))?;
    let wo_id_str = format!("WO-{}-{wo_seq:04}", start_date.format("%Y"));
    let wo_id = WorkOrderId::new(&wo_id_str);
    let rev = Revision::new("A");
    let currency = company_currency(db, &company)?;

    let mut ops = hydrate_ops_engine(db, &company, "ops-mto")?;
    let routing_id = register_configured_routing_for_wo(
        db,
        &mut ops,
        &company,
        &so.plant_id,
        &part_id,
        &rev,
        line.configured_routing_json.as_ref(),
    )?;

    let (wo_components, reservations) = if let Some(ref cfg_bom) = line.configured_bom_json {
        let (c, r) = build_wo_components_and_reservations_from_configured_bom(
            db,
            &company,
            cfg_bom,
            line.qty_ordered,
        )?;
        if !c.is_empty() {
            (c, r)
        } else {
            (
                build_wo_components_from_bom(db, &company, &part_id, None, line.qty_ordered)?,
                build_wo_reservations_from_bom(db, &company, &part_id, None, line.qty_ordered)?,
            )
        }
    } else {
        (
            build_wo_components_from_bom(db, &company, &part_id, None, line.qty_ordered)?,
            build_wo_reservations_from_bom(db, &company, &part_id, None, line.qty_ordered)?,
        )
    };

    let created = ops.create_work_order(
        db,
        caller.actor,
        CreateWorkOrderInput {
            id: wo_id,
            company: company.clone(),
            plant: so.plant_id.clone(),
            part_id: part_id.clone(),
            revision: rev.clone(),
            planned_qty: Qty::new(line.qty_ordered, line.unit),
            routing_id: routing_id.clone(),
            wbs_id: line.wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: None,
            planned_start: start_date,
            planned_due: due_date,
            git_commit: None,
            reservations,
        },
    )?;

    let should_release = can_release && req.auto_release.unwrap_or(true);
    let order = if should_release {
        ops.release_work_order(db, caller.actor, &created.order.id, start_date)?
            .order
    } else {
        created.order
    };

    let line_total = (line.qty_ordered * line.unit_price).round_dp(2);
    if line_total > Decimal::ZERO {
        let _ = ops.link_quoted_revenue(db, caller.actor, &order.id, line_total, None, None);
    }

    let (wo_priority, wo_is_rush) =
        resolve_wo_priority_and_rush(req.priority.as_deref(), req.is_rush, "normal", false);

    let wo_rec = WorkOrderRecord {
        id: wo_id_str.clone(),
        company: company.clone(),
        plant_id: so.plant_id.clone(),
        item_id: part_id,
        revision: rev,
        qty_ordered: line.qty_ordered,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: Some(so.id.clone()),
        wbs_id: line.wbs_id.clone(),
        bom_id: None,
        routing_id: Some(routing_id.as_str().to_string()),
        start_date,
        due_date,
        status: map_ops_wo_status_to_master(&ops, &order),
        cad_commit: None,
        quoted_total: (line_total > Decimal::ZERO).then_some(line_total),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: wo_priority,
        is_rush: wo_is_rush,
        components: wo_components,
        ownership: bomcad_master::ExecutionOwnership::Native,
    };

    db.with_writer_tx(|tx| MasterStore::create(tx, &wo_rec))?;

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": wo_rec,
            "record": wo_rec,
            "ops_work_order": order,
            "sales_order_id": so.id,
            "line_no": line_no,
        }),
        json!({
            "kind": "wo.created",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "sales_order_id": so.id,
            "line_no": line_no,
            "status": wo_rec.status.as_str(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn split_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: SplitWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    if caller.is_agent || !caller.actor.has_permission(Permission::ReleaseProduction) {
        return Err(OpsServiceError::Forbidden(
            "Splitting a work order requires human ReleaseProduction permission".into(),
        ));
    }
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let orig_stored = db
        .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id_str))?
        .ok_or_else(|| OpsServiceError::NotFound(format!("work order '{wo_id_str}' not found")))?;
    if orig_stored.data.company != company {
        return Err(OpsServiceError::NotFound(format!(
            "work order '{wo_id_str}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_write(
        lcaller,
        &company,
        Some(&orig_stored.data.plant_id),
        Permission::ReleaseProduction,
    )?;

    let mut ops = hydrate_ops_engine(db, &company, "ops-split")?;
    let orig_wo_id = WorkOrderId::new(wo_id_str);
    let eff_status = ops
        .work_order(&orig_wo_id)
        .map(|o| map_ops_wo_status_to_master(&ops, o))
        .unwrap_or(orig_stored.data.status);
    if matches!(
        eff_status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) || matches!(
        orig_stored.data.status,
        MasterWorkOrderStatus::Completed
            | MasterWorkOrderStatus::Closed
            | MasterWorkOrderStatus::Cancelled
    ) {
        return Err(OpsServiceError::Validation(format!(
            "Work order '{}' cannot be split because it is already {}.",
            orig_stored.data.id,
            eff_status.as_str()
        )));
    }

    if let Some(sales_id) = orig_stored.data.sales_order_id.as_deref()
        && let Some(sale) =
            db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, sales_id))?
        && sale.data.company == company
        && sale.data.lines.iter().any(|line| {
            line.item_id == orig_stored.data.item_id
                && line
                    .configuration_json
                    .as_ref()
                    .is_some_and(|config| config["study"].is_object())
        })
    {
        return Err(OpsServiceError::Validation(
            "Engineering approved this exact batch. Review separate production runs before splitting the order.".into(),
        ));
    }
    let split_qty = req.split_qty.parse("split_qty")?;
    let completed_qty = ops
        .work_order(&orig_wo_id)
        .map(|o| o.completed_qty)
        .unwrap_or(Decimal::ZERO)
        .max(orig_stored.data.qty_completed);
    let remaining_qty = (orig_stored.data.qty_ordered - completed_qty).max(Decimal::ZERO);
    if split_qty <= Decimal::ZERO || split_qty >= remaining_qty {
        return Err(OpsServiceError::Validation(format!(
            "split_qty ({split_qty}) must be greater than 0 and less than remaining open quantity ({remaining_qty}) on work order '{}'.",
            orig_stored.data.id
        )));
    }

    let orig_qty = orig_stored.data.qty_ordered;
    let parent_new_qty = (orig_qty - split_qty).normalize();

    let (child_priority, child_is_rush) = resolve_wo_priority_and_rush(
        req.new_priority.as_deref(),
        req.new_is_rush,
        &orig_stored.data.priority,
        orig_stored.data.is_rush,
    );
    let child_due_date = parse_date_opt(req.new_due_date.as_deref(), "new_due_date")?
        .unwrap_or(orig_stored.data.due_date);
    let child_start_date = parse_date_opt(req.new_start_date.as_deref(), "new_start_date")?
        .unwrap_or_else(|| orig_stored.data.start_date.min(child_due_date));
    if child_due_date < child_start_date {
        return Err(OpsServiceError::Validation(
            "new_due_date cannot precede new_start_date".into(),
        ));
    }

    let child_id_str = db.with_reader(|conn| {
        let mut idx: u32 = 1;
        loop {
            let cand = format!("{}-S{idx}", orig_stored.data.id);
            let in_master = MasterStore::get::<WorkOrderRecord>(conn, &cand)?.is_some();
            let in_ops = ops.work_order(&WorkOrderId::new(&cand)).is_some();
            if !in_master && !in_ops {
                return Ok(cand);
            }
            idx += 1;
        }
    })?;

    let mut base_components = if !orig_stored.data.components.is_empty() {
        orig_stored.data.components.clone()
    } else {
        build_wo_components_from_bom(
            db,
            &company,
            &orig_stored.data.item_id,
            orig_stored.data.bom_id.as_deref(),
            orig_qty,
        )?
    };
    if let Some(ops_wo) = ops.work_order(&orig_wo_id) {
        for res in &ops_wo.reservations {
            if let Some(comp) = base_components
                .iter_mut()
                .find(|c| c.part_id == res.part_id)
            {
                comp.qty_issued = comp.qty_issued.max(res.issued_qty);
            } else if res.required_qty.value > Decimal::ZERO || res.issued_qty > Decimal::ZERO {
                let description = db
                    .with_reader(|conn| {
                        Ok(
                            MasterStore::get::<ItemRecord>(conn, res.part_id.as_str())?.map(
                                |item| {
                                    if !item.data.name.trim().is_empty() {
                                        item.data.name.trim().to_string()
                                    } else if !item.data.description.trim().is_empty() {
                                        item.data.description.trim().to_string()
                                    } else {
                                        item.data.id.as_str().to_string()
                                    }
                                },
                            ),
                        )
                    })?
                    .unwrap_or_else(|| res.part_id.as_str().to_string());
                base_components.push(WorkOrderComponentRecord {
                    qty_fixed: Decimal::ZERO,
                    part_id: res.part_id.clone(),
                    description,
                    qty_required: res.required_qty.value,
                    qty_issued: res.issued_qty,
                    unit: res.required_qty.unit,
                });
            }
        }
    }

    let mut parent_components = Vec::with_capacity(base_components.len());
    let mut child_components = Vec::with_capacity(base_components.len());
    for comp in base_components {
        if comp.qty_fixed < Decimal::ZERO || comp.qty_fixed > comp.qty_required {
            return Err(OpsServiceError::Validation(format!(
                "Check the fixed batch quantity for {} before splitting.", comp.part_id
            )));
        }
        let variable = comp.qty_required - comp.qty_fixed;
        let split_variable = (variable * split_qty / orig_qty).round_dp(4);
        let child_req = (split_variable + comp.qty_fixed).normalize();
        let new_parent_req = (comp.qty_required - split_variable).normalize();
        if new_parent_req < comp.qty_issued {
            return Err(OpsServiceError::Validation(format!(
                "Cannot split {} units off work order '{}': component '{}' already has {} {} issued to WIP, exceeding the reduced parent requirement ({} {}). Return excess kitted stock before splitting.",
                split_qty.normalize(),
                orig_stored.data.id,
                comp.part_id.as_str(),
                comp.qty_issued.normalize(),
                comp.unit.code(),
                new_parent_req.normalize(),
                comp.unit.code(),
            )));
        }
        if new_parent_req > Decimal::ZERO {
            parent_components.push(WorkOrderComponentRecord {
                qty_fixed: comp.qty_fixed,
                part_id: comp.part_id.clone(),
                description: comp.description.clone(),
                qty_required: new_parent_req,
                qty_issued: comp.qty_issued,
                unit: comp.unit,
            });
        }
        if child_req > Decimal::ZERO {
            child_components.push(WorkOrderComponentRecord {
                qty_fixed: comp.qty_fixed,
                part_id: comp.part_id,
                description: comp.description,
                qty_required: child_req,
                qty_issued: Decimal::ZERO,
                unit: comp.unit,
            });
        }
    }

    let currency = company_currency(db, &company)?;
    let child_wo_id = WorkOrderId::new(&child_id_str);
    let child_routing_id = resolve_real_routing_for_wo(
        db,
        &mut ops,
        &company,
        &orig_stored.data.plant_id,
        &orig_stored.data.item_id,
        &orig_stored.data.revision,
        orig_stored.data.routing_id.as_deref(),
        None,
    )?;
    let child_reservations = build_wo_reservations_from_components_for_plant(
        db,
        &company,
        Some(&orig_stored.data.plant_id),
        &child_components,
    )?;
    let item_std_cost = db.with_reader(|conn| {
        Ok(
            MasterStore::get::<ItemRecord>(conn, orig_stored.data.item_id.as_str())?
                .map(|i| i.data.standard_unit_cost_6dp)
                .filter(|c| *c > Decimal::ZERO),
        )
    })?;

    let created_child = ops.create_work_order(
        db,
        caller.actor,
        CreateWorkOrderInput {
            id: child_wo_id,
            company: company.clone(),
            plant: orig_stored.data.plant_id.clone(),
            part_id: orig_stored.data.item_id.clone(),
            revision: orig_stored.data.revision.clone(),
            planned_qty: Qty::new(split_qty, Unit::Ea),
            routing_id: child_routing_id.clone(),
            wbs_id: orig_stored.data.wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: item_std_cost,
            planned_start: child_start_date,
            planned_due: child_due_date,
            git_commit: orig_stored.data.cad_commit.clone(),
            reservations: child_reservations,
        },
    )?;

    let should_release_child = matches!(
        eff_status,
        MasterWorkOrderStatus::Released | MasterWorkOrderStatus::InProgress
    );
    let child_ops_order = if should_release_child {
        ops.release_work_order(db, caller.actor, &created_child.order.id, child_start_date)?
            .order
    } else {
        created_child.order
    };

    let mut parent_rec = orig_stored.data.clone();
    parent_rec.qty_ordered = parent_new_qty;
    parent_rec.components = parent_components;

    let child_rec = WorkOrderRecord {
        id: child_id_str,
        company: company.clone(),
        plant_id: parent_rec.plant_id.clone(),
        item_id: parent_rec.item_id.clone(),
        revision: parent_rec.revision.clone(),
        qty_ordered: split_qty,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: parent_rec.sales_order_id.clone(),
        wbs_id: parent_rec.wbs_id.clone(),
        bom_id: parent_rec.bom_id.clone(),
        routing_id: Some(child_routing_id.as_str().to_string()),
        start_date: child_start_date,
        due_date: child_due_date,
        status: map_ops_wo_status_to_master(&ops, &child_ops_order),
        cad_commit: parent_rec.cad_commit.clone(),
        quoted_total: None,
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: child_priority,
        is_rush: child_is_rush,
        components: child_components,
        ownership: parent_rec.ownership.clone(),
    };

    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &parent_rec, orig_stored.version)?;
        MasterStore::create(tx, &child_rec)?;
        Ok(())
    })?;

    let split_reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Work order split")
        .to_string();
    let mut parent_events = Vec::new();
    if !parent_rec.components.is_empty() {
        parent_events.push(EventEnvelope::new(
            company.clone(),
            Some(parent_rec.plant_id.clone()),
            &caller.actor.id,
            "ops-split",
            "wo",
            &parent_rec.id,
            "wo.components_updated",
            json!({
                "work_order_id": parent_rec.id,
                "priority": parent_rec.priority,
                "is_rush": parent_rec.is_rush,
                "components_replaced": true,
                "component_count": parent_rec.components.len(),
                "components": parent_rec.components,
            }),
        ));
    }
    parent_events.push(EventEnvelope::new(
        company.clone(),
        Some(parent_rec.plant_id.clone()),
        &caller.actor.id,
        "ops-split",
        "wo",
        &parent_rec.id,
        "wo.split",
        json!({
            "parent_work_order_id": parent_rec.id,
            "child_work_order_id": child_rec.id,
            "original_qty": orig_qty.normalize().to_string(),
            "parent_new_qty": parent_new_qty.normalize().to_string(),
            "split_qty": split_qty.normalize().to_string(),
            "child_priority": child_rec.priority,
            "child_is_rush": child_rec.is_rush,
            "child_due_date": child_rec.due_date.to_string(),
            "reason": split_reason,
        }),
    ));
    db.append(&parent_events)?;

    Ok(OpsOutcome::with_event(
        json!({
            "parent_work_order": parent_rec,
            "child_work_order": child_rec,
            "split_qty": split_qty.normalize().to_string(),
            "ops_child_work_order": child_ops_order,
        }),
        json!({
            "kind": "wo.split",
            "company": company.as_str(),
            "parent_work_order_id": parent_rec.id,
            "child_work_order_id": child_rec.id,
            "split_qty": split_qty.normalize().to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use bomcad_erp_core::{Actor, CompanyCode, Currency, PlantId, StorageLocation};
    use bomcad_ledger::inventory_service::build_tenant_ledger_policy;
    use bomcad_ledger::{LedgerService, MovementRequest};
    use bomcad_master::{BusinessProfile, CompanyRecord, ItemKind, PlantRecord, PostalAddress};
    use chrono::NaiveDate;

    use crate::OpsEngine;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    #[test]
    fn split_work_order_in_p200_creates_child_reservations_in_p200_storage_location() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let p200 = PlantId::new("P200");
        let actor = Actor::system_admin("planner-1");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Multi-Plant Ops Co".into(),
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
            for (pl, name) in [(&p100, "Milwaukee"), (&p200, "Stuttgart")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: pl.clone(),
                        company: co.clone(),
                        name: name.into(),
                        address: PostalAddress::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            for (id, kind, cost) in [
                ("MHC-CAST-01", ItemKind::Purchased, 48i64),
                ("MHC-SPOOL-01", ItemKind::Manufactured, 92i64),
            ] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(id),
                        company: co.clone(),
                        sku: id.into(),
                        name: id.into(),
                        description: String::new(),
                        kind,
                        base_unit: Unit::Ea,
                        uom_conversions: Vec::new(),
                        standard_unit_cost_6dp: Decimal::from(cost),
                        default_sell_price: Decimal::from(cost * 2),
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
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-P200-01".into(),
                    company: co.clone(),
                    plant_id: p200.clone(),
                    item_id: PartId::new("MHC-SPOOL-01"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(20),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 6, 10),
                    due_date: d(2026, 6, 18),
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".into(),
                    is_rush: false,
                    components: vec![WorkOrderComponentRecord {
                        qty_fixed: Decimal::from(2),
                        part_id: PartId::new("MHC-CAST-01"),
                        description: "Casting".into(),
                        qty_required: Decimal::from(22),
                        qty_issued: Decimal::ZERO,
                        unit: Unit::Ea,
                    }],
                    ownership: bomcad_master::ExecutionOwnership::Native,
                },
            )?;
            Ok(())
        })
        .expect("seed split WO fixture");

        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        for (pl, sloc, ref_id) in [(&p100, "WH-MKE", "INIT-P100"), (&p200, "WH-STG", "INIT-P200")] {
            LedgerService::post_movement(
                &db,
                &actor,
                &policy,
                MovementRequest::goods_receipt_po(
                    co.clone(),
                    pl.clone(),
                    StorageLocation::new(sloc),
                    PartId::new("MHC-CAST-01"),
                    Qty::new(Decimal::from(60), Unit::Ea),
                    Decimal::from(48),
                    d(2026, 6, 1),
                    ref_id,
                ),
            )
            .expect("seed stock");
        }

        let outcome = split_work_order(
            &db,
            caller,
            "WO-P200-01",
            SplitWorkOrderBody {
                company: Some("US01".into()),
                split_qty: FlexDec::Int(8),
                new_priority: Some("high".into()),
                new_is_rush: Some(true),
                new_due_date: None,
                new_start_date: None,
                reason: Some("Split urgent batch".into()),
            },
        )
        .expect("split work order in P200");

        let child_id = outcome.data["child_work_order"]["id"]
            .as_str()
            .expect("child WO id");
        assert_eq!(outcome.data["child_work_order"]["plant_id"], "P200");

        let mut ops = OpsEngine::new("verify");
        ops.replay_orders_from_store(&db, Some(&co))
            .expect("replay work orders");
        let child_wo = ops
            .work_order(&WorkOrderId::new(child_id))
            .expect("replayed child work order");
        assert_eq!(child_wo.plant, p200);
        assert_eq!(child_wo.reservations.len(), 1);
        assert_eq!(child_wo.reservations[0].part_id, PartId::new("MHC-CAST-01"));
        assert_eq!(
            child_wo.reservations[0].required_qty.value,
            Decimal::from(10)
        );
        let parent = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, "WO-P200-01"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(parent.components[0].qty_fixed, Decimal::from(2));
        assert_eq!(parent.components[0].qty_required, Decimal::from(14));
        assert_eq!(
            child_wo.reservations[0].storage_location,
            StorageLocation::new("WH-STG")
        );
    }
}
