//! Persistent MRP exception triage and one-click OMDU exception execution across purchase orders,
//! work orders, stock transfers, planned orders and shortages.

mod transfer;

use std::collections::BTreeSet;

use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, EventEnvelope, EventStore, PartId, Permission, PlantId,
};
use bomcad_master::{
    ItemKind, ItemRecord, MasterStore, PlannedOrderKind as MasterPlannedOrderKind,
    PlannedOrderRecord, PlannedOrderStatus, PlantRecord, PoExpediteNoteRecord, PurchaseOrderRecord,
    PurchaseOrderStatus, SpecialProcurement, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus, has_master_schema,
};
use bomcad_mrp::{MrpException, MrpExceptionKind, MrpOutput, PlannedOrderKind, run_mrp_v2};
use bomcad_ops::{OpsEngine, WorkOrderId};
use bomcad_platform_db::{MrpExceptionTriageRow, TenantDb};
use bomcad_procure::{PoStatus, PurchaseOrder};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mrp_hydration::{HydratedTenantMrp, hydrate_live_tenant_mrp, list_all_master};
use crate::service::resolve_company_code;

use super::planned_orders::{ConvertPlannedOrderRequest, convert_single_planned_order};
use super::{
    MrpCaller, MrpError, MrpOutcome, MrpResult, PERMS_MRP_EXCEPTION_EXECUTE, enforce_tenant_read,
    enforce_tenant_write, enforce_tenant_write_any, ensure_po_in_event_store, parse_opt_date,
    parse_opt_positive_decimal, parse_planning_date,
};

#[derive(Debug, Default, Deserialize)]
pub struct TriageQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SaveTriageRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub exception_key: String,
    pub status: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ExecuteExceptionRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub exception_code: Option<String>,
    pub reference_id: String,
    pub action: String,
    #[serde(default)]
    pub target_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default, alias = "plant_id")]
    pub plant: Option<String>,
    #[serde(default, alias = "qty")]
    pub quantity: Option<Value>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

/// Builds the canonical plant-scoped OMDU triage key (`{plant}:{code}:{ref}`).
pub fn build_omdu_triage_key(
    plant_id: Option<&str>,
    exception_code: Option<&str>,
    reference_id: &str,
) -> String {
    let plant = plant_id.map(str::trim).filter(|s| !s.is_empty());
    let code = exception_code.map(str::trim).filter(|s| !s.is_empty());
    let ref_id = reference_id.trim();
    match (plant, code) {
        (Some(p), Some(c)) => format!("{p}:{c}:{ref_id}"),
        (Some(p), None) => format!("{p}:{ref_id}"),
        (None, Some(c)) => format!("{c}:{ref_id}"),
        (None, None) => ref_id.to_string(),
    }
}

/// Checks whether a persisted triage key matches `(plant_id, exception_code, reference_id)`,
/// matching the plant-scoped key first and remaining readable for older unprefixed keys.
pub fn triage_key_matches_exception(
    stored_key: &str,
    plant_id: Option<&str>,
    exception_code: Option<&str>,
    reference_id: &str,
) -> bool {
    let stored = stored_key.trim();
    if stored.is_empty() {
        return false;
    }
    let canonical = build_omdu_triage_key(plant_id, exception_code, reference_id);
    if stored.eq_ignore_ascii_case(&canonical) {
        return true;
    }
    let without_plant = build_omdu_triage_key(None, exception_code, reference_id);
    if stored.eq_ignore_ascii_case(&without_plant) {
        return true;
    }
    stored.eq_ignore_ascii_case(reference_id.trim())
}

fn triage_key_matches_plant(
    stored_key: &str,
    plant_filter: &str,
    known_plants_upper: &BTreeSet<String>,
) -> bool {
    let trimmed = stored_key.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.splitn(3, ':').collect();
    match parts.as_slice() {
        [prefix, _, _] => prefix.trim().eq_ignore_ascii_case(plant_filter),
        [prefix, _] => {
            let prefix_upper = prefix.trim().to_ascii_uppercase();
            if known_plants_upper.contains(&prefix_upper) {
                prefix.trim().eq_ignore_ascii_case(plant_filter)
            } else {
                true
            }
        }
        _ => true,
    }
}

fn exception_kind_matches(kind: MrpExceptionKind, code: &str) -> bool {
    let norm = code.trim().to_ascii_lowercase();
    match kind {
        MrpExceptionKind::Expedite => matches!(norm.as_str(), "expedite" | "10"),
        MrpExceptionKind::Defer => matches!(norm.as_str(), "defer" | "15"),
        MrpExceptionKind::Cancel => matches!(norm.as_str(), "cancel" | "20"),
        MrpExceptionKind::PastDue => matches!(norm.as_str(), "past_due" | "05" | "06"),
        MrpExceptionKind::Shortage => norm == "shortage",
        MrpExceptionKind::SafetyStockBreach => norm == "safety_stock_breach",
    }
}

fn find_matching_live_exception<'a>(
    exceptions: &'a [MrpException],
    ref_id: &str,
    plant_opt: Option<&PlantId>,
    part_opt: Option<&PartId>,
    code_opt: Option<&str>,
) -> Option<&'a MrpException> {
    let base_matches = |e: &MrpException| -> bool {
        e.reference_id.eq_ignore_ascii_case(ref_id)
            && plant_opt.is_none_or(|pl| e.plant.as_ref() == Some(pl))
            && part_opt.is_none_or(|p| &e.part_id == p)
    };
    if let Some(code) = code_opt
        && let Some(exact) = exceptions
            .iter()
            .find(|e| base_matches(e) && exception_kind_matches(e.kind, code))
    {
        return Some(exact);
    }
    exceptions.iter().find(|e| base_matches(e))
}

pub fn list_exception_triage(
    db: &TenantDb,
    caller: &MrpCaller,
    query: &TriageQuery,
) -> MrpResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let mut triage = db.list_mrp_exception_triage(&company)?;
    if let Some(plant_filter) = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let plant_id = PlantId::new(plant_filter);
        if !caller.actor.can_access_scope(&company, Some(&plant_id)) {
            return Err(MrpError::Forbidden(format!(
                "plant '{plant_filter}' is outside caller scope"
            )));
        }
        let mut plant_recs = list_all_master::<PlantRecord>(db, &company).unwrap_or_default();
        plant_recs.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
        let mut known_plants_upper: BTreeSet<String> = plant_recs
            .into_iter()
            .map(|p| p.plant_id.as_str().trim().to_ascii_uppercase())
            .collect();
        known_plants_upper.insert(plant_filter.to_ascii_uppercase());
        triage.retain(|row| {
            triage_key_matches_plant(&row.exception_key, plant_filter, &known_plants_upper)
        });
    }
    Ok(json!({
        "company": company.as_str(),
        "triage": triage,
    }))
}

pub fn save_exception_triage(
    db: &TenantDb,
    caller: &MrpCaller,
    req: SaveTriageRequest,
) -> MrpResult<MrpOutcome> {
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    enforce_tenant_write(caller, &company, None, Permission::WriteDraft)?;

    let key = req.exception_key.trim();
    if key.is_empty() {
        return Err(MrpError::Validation(
            "exception_key must not be empty".into(),
        ));
    }
    let status_norm = req.status.trim().to_ascii_lowercase();
    if !matches!(
        status_norm.as_str(),
        "open" | "acknowledged" | "deferred" | "resolved"
    ) {
        return Err(MrpError::Validation(format!(
            "invalid triage status '{}'; expected open, acknowledged, deferred, or resolved",
            req.status
        )));
    }

    let row = MrpExceptionTriageRow {
        company: company.clone(),
        exception_key: key.to_string(),
        status: status_norm,
        note: req
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        updated_by: caller.actor.id.clone(),
        updated_at: Utc::now().to_rfc3339(),
    };
    db.upsert_mrp_exception_triage(&row)?;

    let event = json!({
        "kind": "mrp.exception_triaged",
        "company": company.as_str(),
        "exception_key": row.exception_key,
        "status": row.status,
        "actor": caller.actor.id,
    });

    Ok(MrpOutcome {
        data: json!({ "triage": row }),
        events: vec![event],
    })
}

fn split_po_line_reference(raw: &str) -> (&str, Option<u32>) {
    if let Some((base, suffix)) = raw.rsplit_once("-L")
        && let Ok(line_no) = suffix.parse::<u32>()
    {
        return (base, Some(line_no));
    }
    (raw, None)
}

fn parse_bucket_date(ref_id: &str) -> Option<NaiveDate> {
    let rest = ref_id
        .strip_prefix("BUCKET-")
        .or_else(|| ref_id.strip_prefix("bucket-"))
        .or_else(|| {
            if ref_id.len() >= 7 && ref_id[..7].eq_ignore_ascii_case("BUCKET-") {
                Some(&ref_id[7..])
            } else {
                None
            }
        })?;
    let date_part = rest.get(..10).unwrap_or(rest);
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
}

fn resolve_item_planned_order_spec(
    hydrated: &HydratedTenantMrp,
    part_id: &PartId,
    plant_id: &PlantId,
) -> (MasterPlannedOrderKind, Option<PlantId>, i64) {
    let item = hydrated.items_by_id.get(part_id);
    let settings = item
        .and_then(|i| i.plant_mrp.get(plant_id.as_str()))
        .cloned()
        .unwrap_or_default();
    let has_bom = hydrated
        .active_boms
        .contains_key(&(part_id.clone(), plant_id.clone()));
    let proc_type = settings
        .procurement_type
        .as_deref()
        .or_else(|| item.and_then(|i| i.procurement_type.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase);

    let (kind, source_plant) = match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => match settings.source_plant.clone() {
            Some(src) if src != *plant_id => (MasterPlannedOrderKind::Transfer, Some(src)),
            _ => (MasterPlannedOrderKind::Buy, None),
        },
        SpecialProcurement::Subcontract30 => (MasterPlannedOrderKind::Subcontract, None),
        SpecialProcurement::Phantom50 => (MasterPlannedOrderKind::Make, None),
        SpecialProcurement::None => match proc_type.as_deref() {
            Some("E") => (MasterPlannedOrderKind::Make, None),
            Some("F") => (MasterPlannedOrderKind::Buy, None),
            Some("X") => {
                if has_bom {
                    (MasterPlannedOrderKind::Make, None)
                } else {
                    (MasterPlannedOrderKind::Buy, None)
                }
            }
            _ => match item.map(|i| i.kind) {
                Some(ItemKind::Manufactured | ItemKind::Phantom) => {
                    (MasterPlannedOrderKind::Make, None)
                }
                _ => {
                    if has_bom {
                        (MasterPlannedOrderKind::Make, None)
                    } else {
                        (MasterPlannedOrderKind::Buy, None)
                    }
                }
            },
        },
    };

    let lead_days = match kind {
        MasterPlannedOrderKind::Make => settings
            .in_house_production_days
            .unwrap_or(settings.lead_time_days),
        MasterPlannedOrderKind::Buy
        | MasterPlannedOrderKind::Subcontract
        | MasterPlannedOrderKind::Transfer => settings
            .planned_delivery_days
            .unwrap_or(settings.lead_time_days),
    };
    (kind, source_plant, i64::from(lead_days).max(0))
}

fn load_live_mrp<'a>(
    cache: &'a mut Option<(HydratedTenantMrp, MrpOutput)>,
    db: &TenantDb,
    company: &CompanyCode,
    planning_date: NaiveDate,
) -> MrpResult<&'a (HydratedTenantMrp, MrpOutput)> {
    if cache.is_none() {
        let hydrated = hydrate_live_tenant_mrp(db, company, None, planning_date, None)?;
        let out = run_mrp_v2(&hydrated.mrp_input)?;
        *cache = Some((hydrated, out));
    }
    Ok(cache.as_ref().expect("populated above"))
}

struct ExceptionExecutionOutcome {
    entity_kind: &'static str,
    resolved_id: String,
    plant_id: Option<PlantId>,
    event_id: Option<String>,
    updated_doc: Value,
    created_order_id: Option<String>,
    planned_order: Option<Value>,
    work_order: Option<Value>,
    purchase_order: Option<Value>,
    stock_transfer_order: Option<Value>,
}

fn resolve_plant_calendar(
    db: &TenantDb,
    hydrated: Option<&HydratedTenantMrp>,
    plant_id: &PlantId,
    planning_date: NaiveDate,
) -> BusinessCalendar {
    if let Some(h) = hydrated {
        return h
            .mrp_input
            .plant_calendars
            .get(plant_id)
            .cloned()
            .unwrap_or_else(|| h.mrp_input.calendar.clone());
    }
    let plan_year = planning_date.year();
    if let Ok(Some(stored)) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        MasterStore::get::<PlantRecord>(conn, plant_id.as_str())
    }) {
        return BusinessCalendar::from_code(
            &stored.data.calendar_code,
            &stored.data.country_iso2,
            plan_year,
        );
    }
    BusinessCalendar::from_code("STD", "", plan_year)
}

fn clamp_order_dates_working_days(
    raw_due: NaiveDate,
    planning_date: NaiveDate,
    lead_days: i64,
    cal: &BusinessCalendar,
) -> (NaiveDate, NaiveDate) {
    let lead = lead_days.max(0);
    let floor_start = cal.next_working_day(planning_date);
    let new_start = cal.sub_working_days(raw_due, lead).max(floor_start);
    let new_due = raw_due.max(cal.add_working_days(new_start, lead));
    (new_start, new_due)
}

#[allow(clippy::too_many_arguments)]
fn compute_planned_order_reschedule_dates(
    action_norm: &str,
    cur_start: NaiveDate,
    cur_due: NaiveDate,
    planning_date: NaiveDate,
    requested_target: Option<NaiveDate>,
    item_lead_days: i64,
    cal: &BusinessCalendar,
    ref_id: &str,
) -> MrpResult<(NaiveDate, NaiveDate)> {
    let is_past_due = cur_start < planning_date || cur_due < planning_date;
    let advance_past_due = matches!(action_norm, "reschedule" | "expedite") && is_past_due;
    let target = requested_target
        .or_else(|| (action_norm == "expedite" || advance_past_due).then_some(planning_date))
        .ok_or_else(|| {
            MrpError::Validation(format!(
                "{action_norm} on planned order '{ref_id}' requires target_date"
            ))
        })?;
    let lead_days = if item_lead_days > 0 {
        item_lead_days
    } else {
        cal.working_days_between(cur_start, cur_due).max(0)
    };
    Ok(clamp_order_dates_working_days(
        target,
        planning_date,
        lead_days,
        cal,
    ))
}

fn lookup_item_lead_time_days(
    db: &TenantDb,
    part_id: &PartId,
    plant_id: &PlantId,
    kind: MasterPlannedOrderKind,
) -> i64 {
    let Ok(Some(stored)) = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        MasterStore::get::<ItemRecord>(conn, part_id.as_str())
    }) else {
        return 0;
    };
    let Some(settings) = stored.data.plant_mrp.get(plant_id.as_str()) else {
        return 0;
    };
    let days = match kind {
        MasterPlannedOrderKind::Make => settings
            .in_house_production_days
            .unwrap_or(settings.lead_time_days),
        MasterPlannedOrderKind::Buy
        | MasterPlannedOrderKind::Subcontract
        | MasterPlannedOrderKind::Transfer => settings
            .planned_delivery_days
            .unwrap_or(settings.lead_time_days),
    };
    i64::from(days).max(0)
}

fn convert_planned_order_for_exception(
    db: &TenantDb,
    caller: &MrpCaller,
    hydrated: &HydratedTenantMrp,
    live_out: &MrpOutput,
    plo_rec: &PlannedOrderRecord,
    planning_date: NaiveDate,
) -> MrpResult<ExceptionExecutionOutcome> {
    let can_make = !caller.is_agent
        && (caller.actor.has_permission(Permission::ReleaseProduction)
            || caller.actor.has_permission(Permission::Admin));
    let can_sto = !caller.is_agent && caller.actor.has_permission(Permission::WriteDraft);

    let (target, status_override) = match plo_rec.kind {
        MasterPlannedOrderKind::Make if can_make => (Some("wo".to_string()), None),
        MasterPlannedOrderKind::Transfer if can_sto && plo_rec.source_plant.is_some() => {
            (Some("sto".to_string()), None)
        }
        MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
            (Some("po".to_string()), Some("draft".to_string()))
        }
        _ => {
            let plo_val = serde_json::to_value(plo_rec).unwrap_or(Value::Null);
            return Ok(ExceptionExecutionOutcome {
                entity_kind: "planned_order",
                resolved_id: plo_rec.id.clone(),
                plant_id: Some(plo_rec.plant_id.clone()),
                event_id: None,
                updated_doc: plo_val.clone(),
                created_order_id: Some(plo_rec.id.clone()),
                planned_order: Some(plo_val),
                work_order: None,
                purchase_order: None,
                stock_transfer_order: None,
            });
        }
    };

    let convert_req = ConvertPlannedOrderRequest {
        company: Some(hydrated.company.as_str().to_string()),
        plant: Some(plo_rec.plant_id.as_str().to_string()),
        planning_date: Some(planning_date.to_string()),
        target,
        is_subcontract: Some(matches!(plo_rec.kind, MasterPlannedOrderKind::Subcontract)),
        status: status_override,
        source_plant: plo_rec
            .source_plant
            .as_ref()
            .map(|p| p.as_str().to_string()),
        ..Default::default()
    };
    let outcome = convert_single_planned_order(
        db,
        caller,
        hydrated,
        live_out,
        &plo_rec.id,
        planning_date,
        &convert_req,
    )?;
    let plo_val = serde_json::to_value(&outcome.planned_order).unwrap_or(Value::Null);
    let doc_val = outcome.document.clone();
    let (work_order, purchase_order, stock_transfer_order) = match outcome.converted_kind {
        "work_order" => (Some(doc_val.clone()), None, None),
        "purchase_order" | "subcontract_purchase_order" => (None, Some(doc_val.clone()), None),
        "stock_transfer_order" => (None, None, Some(doc_val.clone())),
        _ => (None, None, None),
    };
    Ok(ExceptionExecutionOutcome {
        entity_kind: outcome.converted_kind,
        resolved_id: outcome.converted_id.clone(),
        plant_id: Some(plo_rec.plant_id.clone()),
        event_id: None,
        updated_doc: doc_val,
        created_order_id: Some(outcome.converted_id),
        planned_order: Some(plo_val),
        work_order,
        purchase_order,
        stock_transfer_order,
    })
}

pub fn execute_exception(
    db: &TenantDb,
    caller: &MrpCaller,
    req: ExecuteExceptionRequest,
) -> MrpResult<MrpOutcome> {
    let has_any_omdu_perm = !caller.is_agent
        && PERMS_MRP_EXCEPTION_EXECUTE
            .iter()
            .any(|p| caller.actor.has_permission(*p));
    if !has_any_omdu_perm {
        return Err(MrpError::Forbidden(
            "Executing MRP exception actions requires human planning, procurement, or production permissions".into(),
        ));
    }
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let ref_id = req.reference_id.trim();
    if ref_id.is_empty() {
        return Err(MrpError::Validation("reference_id must not be empty".into()));
    }
    let action_norm = req.action.trim().to_ascii_lowercase();
    if !matches!(
        action_norm.as_str(),
        "expedite" | "defer" | "reschedule" | "cancel" | "create_order"
    ) {
        return Err(MrpError::Validation(format!(
            "unsupported exception action '{}'; expected 'create_order', 'expedite', 'defer', 'reschedule', or 'cancel'",
            req.action
        )));
    }

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let req_part_opt = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new);
    let req_plant_opt = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let req_qty_opt = parse_opt_positive_decimal(req.quantity.as_ref(), "quantity")?;

    let req_code_opt = req
        .exception_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut live_mrp_cache: Option<(HydratedTenantMrp, MrpOutput)> = None;

    let mut target_date = parse_opt_date(req.target_date.as_deref(), "target_date")?;
    if matches!(action_norm.as_str(), "expedite" | "defer" | "reschedule")
        && target_date.is_none()
        && let Ok((_, out)) = load_live_mrp(&mut live_mrp_cache, db, &company, planning_date)
    {
        target_date = find_matching_live_exception(
            &out.exceptions,
            ref_id,
            req_plant_opt.as_ref(),
            req_part_opt.as_ref(),
            req_code_opt,
        )
        .and_then(|e| e.recommended_date);
    }
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "MRP OMDU {} ({})",
                action_norm,
                req.exception_code.as_deref().unwrap_or("exception")
            )
        });

    let is_bucket_ref = ref_id.len() >= 7 && ref_id[..7].eq_ignore_ascii_case("BUCKET-");
    let (base_po_id, line_no_opt) = split_po_line_reference(ref_id);
    let event_po = if is_bucket_ref {
        None
    } else {
        PurchaseOrder::replay_from_store_for_company(db, &company, base_po_id).ok()
    };
    let master_po = if is_bucket_ref {
        None
    } else {
        db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<PurchaseOrderRecord>(conn, base_po_id)
        })?
    };

    let outcome: ExceptionExecutionOutcome = if is_bucket_ref {
        let (hydrated, live_out) =
            load_live_mrp(&mut live_mrp_cache, db, &company, planning_date)?;
        let matched_exc = find_matching_live_exception(
            &live_out.exceptions,
            ref_id,
            req_plant_opt.as_ref(),
            req_part_opt.as_ref(),
            req_code_opt,
        );
        let plant_id = req_plant_opt
            .clone()
            .or_else(|| matched_exc.and_then(|e| e.plant.clone()))
            .unwrap_or_else(|| hydrated.default_plant.clone());
        enforce_tenant_write_any(caller, &company, Some(&plant_id), PERMS_MRP_EXCEPTION_EXECUTE)?;

        if action_norm == "cancel" {
            ExceptionExecutionOutcome {
                entity_kind: "mrp_bucket",
                resolved_id: ref_id.to_string(),
                plant_id: Some(plant_id.clone()),
                event_id: None,
                updated_doc: json!({
                    "reference_id": ref_id,
                    "plant_id": plant_id,
                    "status": "cancelled",
                }),
                created_order_id: None,
                planned_order: None,
                work_order: None,
                purchase_order: None,
                stock_transfer_order: None,
            }
        } else {
            let part_id = req_part_opt
                .clone()
                .or_else(|| matched_exc.map(|e| e.part_id.clone()))
                .ok_or_else(|| {
                    MrpError::Validation(format!(
                        "bucket exception '{ref_id}' requires part_id or a matching live MRP bucket exception"
                    ))
                })?;
            let qty = req_qty_opt
                .or_else(|| matched_exc.map(|e| e.qty).filter(|q| *q > Decimal::ZERO))
                .unwrap_or(Decimal::ONE);
            let raw_due = target_date
                .or_else(|| matched_exc.and_then(|e| e.recommended_date))
                .or_else(|| matched_exc.map(|e| e.date))
                .or_else(|| parse_bucket_date(ref_id))
                .unwrap_or(planning_date);

            let (plo_kind, source_plant, lead_days) =
                resolve_item_planned_order_spec(hydrated, &part_id, &plant_id);
            let cal = resolve_plant_calendar(db, Some(hydrated), &plant_id, planning_date);
            let (start_date, due_date) =
                clamp_order_dates_working_days(raw_due, planning_date, lead_days, &cal);
            target_date = Some(due_date);
            let seq = db.next_sequence("PLO-EXC")?;
            let plo_id = format!("PLO-EXC-{seq:06}");
            let plo_rec = PlannedOrderRecord {
                id: plo_id.clone(),
                company: company.clone(),
                plant_id: plant_id.clone(),
                part_id: part_id.clone(),
                segment: matched_exc
                    .filter(|e| !e.segment.is_unrestricted())
                    .map(|e| e.segment.to_string()),
                kind: plo_kind,
                qty,
                start_date,
                due_date,
                firmed: true,
                root_pegging_ref: Some(ref_id.to_string()),
                source_plant,
                status: PlannedOrderStatus::Firmed,
                converted_ref: None,
            };
            db.with_writer_tx(|tx| {
                MasterStore::create(tx, &plo_rec)?;
                Ok(())
            })?;

            if action_norm == "create_order" {
                convert_planned_order_for_exception(
                    db,
                    caller,
                    hydrated,
                    live_out,
                    &plo_rec,
                    planning_date,
                )?
            } else {
                let plo_val = serde_json::to_value(&plo_rec).unwrap_or(Value::Null);
                ExceptionExecutionOutcome {
                    entity_kind: "planned_order",
                    resolved_id: plo_id.clone(),
                    plant_id: Some(plant_id),
                    event_id: None,
                    updated_doc: plo_val.clone(),
                    created_order_id: Some(plo_id),
                    planned_order: Some(plo_val),
                    work_order: None,
                    purchase_order: None,
                    stock_transfer_order: None,
                }
            }
        }
    } else if let Some(sto) = db.get_sto(ref_id)?.filter(|row| row.company == company) {
        if req_plant_opt.as_ref().is_some_and(|p| p.as_str() != sto.receiving_plant)
            || req_part_opt.as_ref().is_some_and(|p| p.as_str() != sto.part_id)
        {
            return Err(MrpError::Validation(format!(
                "Transfer {ref_id} does not match this part and destination."
            )));
        }
        transfer::change_transfer(db, caller, sto, &action_norm, target_date, &reason)?
    } else if event_po.is_some() || master_po.is_some() {
        let plant_id = event_po
            .as_ref()
            .map(|p| p.plant.clone())
            .or_else(|| master_po.as_ref().map(|m| m.data.plant_id.clone()))
            .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

        let (ek, rid, eid, doc) = match action_norm.as_str() {
            "create_order" => {
                return Err(MrpError::Validation(format!(
                    "Purchase order '{base_po_id}' already exists; create_order applies to shortages or planned orders"
                )));
            }
            "expedite" | "defer" | "reschedule" => {
                enforce_tenant_write_any(
                    caller,
                    &company,
                    Some(&plant_id),
                    &[
                        Permission::EditPlanningParams,
                        Permission::ApprovePo,
                        Permission::ManageProcurementMaster,
                    ],
                )?;
                let new_date = target_date.ok_or_else(|| {
                    MrpError::Validation(format!(
                        "{action_norm} on PO '{base_po_id}' requires target_date (YYYY-MM-DD)"
                    ))
                })?;
                let current_expected = master_po
                    .as_ref()
                    .and_then(|m| {
                        line_no_opt
                            .and_then(|ln| m.data.lines.iter().find(|l| l.line_no == ln))
                            .and_then(|l| l.vendor_confirmed_date.or(l.vendor_promise_date))
                            .or(m.data.vendor_confirmed_date)
                            .or(m.data.expected_date)
                            .or_else(|| {
                                m.data
                                    .lines
                                    .iter()
                                    .filter(|l| l.qty_ordered > l.qty_received)
                                    .filter_map(|l| l.vendor_confirmed_date.or(l.vendor_promise_date))
                                    .min()
                            })
                    })
                    .or_else(|| {
                        event_po.as_ref().and_then(|p| {
                            line_no_opt
                                .and_then(|ln| p.lines.iter().find(|l| l.line_no == ln))
                                .and_then(|l| l.expected_delivery)
                                .or_else(|| {
                                    p.lines
                                        .iter()
                                        .filter(|l| l.open_qty() > Decimal::ZERO)
                                        .filter_map(|l| l.expected_delivery)
                                        .min()
                                })
                        })
                    });
                if action_norm == "defer"
                    && let Some(cur) = current_expected
                    && new_date < cur
                {
                    return Err(MrpError::Validation(format!(
                        "Deferring PO '{base_po_id}' requires target_date ({new_date}) on or after current expected delivery date ({cur})."
                    )));
                }
                let is_pull_in = current_expected.is_some_and(|cur| new_date < cur);
                if action_norm == "expedite" || (action_norm == "reschedule" && is_pull_in) {
                    let is_terminal = master_po.as_ref().is_some_and(|m| {
                        matches!(
                            m.data.status,
                            PurchaseOrderStatus::Closed | PurchaseOrderStatus::Cancelled
                        )
                    }) || event_po.as_ref().is_some_and(|p| {
                        matches!(p.status, PoStatus::Closed | PoStatus::Cancelled)
                    });
                    if is_terminal {
                        return Err(MrpError::Validation(format!(
                            "Purchase order '{base_po_id}' cannot be expedited because it is already closed or cancelled."
                        )));
                    }
                    let ev = EventEnvelope::new(
                        company.clone(),
                        Some(plant_id.clone()),
                        &caller.actor.id,
                        "mrp-exception",
                        "po",
                        base_po_id,
                        "po.expedite_requested",
                        json!({
                            "po_id": base_po_id,
                            "line_no": line_no_opt,
                            "required_date": new_date.to_string(),
                            "vendor_ack_status": "expedite_requested",
                            "requested_by": caller.actor.id,
                            "reason": reason,
                        }),
                    );
                    let appended = db.append(&[ev])?;
                    let ev_id = appended.first().map(|e| e.id.to_string());
                    let author = if !caller.actor.display_name.trim().is_empty() {
                        caller.actor.display_name.trim().to_string()
                    } else {
                        caller.actor.id.clone()
                    };
                    let scope_label = match line_no_opt {
                        Some(ln) => format!("line {ln}"),
                        None => "open lines".to_string(),
                    };
                    let doc = if let Some(stored) = master_po {
                        let mut updated = stored.data;
                        updated.required_date = Some(new_date);
                        updated.vendor_confirmed_date = None;
                        updated.vendor_ack_status = Some("expedite_requested".to_string());
                        for line in &mut updated.lines {
                            let open = line.qty_ordered > line.qty_received;
                            let matches_line = line_no_opt.is_none_or(|ln| line.line_no == ln);
                            if open && matches_line {
                                line.required_date = Some(new_date);
                                line.vendor_confirmed_date = None;
                            }
                        }
                        let note_seq = updated.expedite_notes.len() + 1;
                        updated.expedite_notes.push(PoExpediteNoteRecord {
                            id: format!("EXP-{}-{note_seq:03}", updated.id),
                            created_at: Utc::now().to_rfc3339(),
                            author,
                            note: format!(
                                "Expedite requested for {scope_label} to {new_date} ({reason}) — awaiting supplier confirmation."
                            ),
                            confirmed_date: None,
                            status: Some("expedite_requested".to_string()),
                        });
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({
                            "id": base_po_id,
                            "required_date": new_date,
                            "vendor_confirmed_date": Value::Null,
                            "vendor_ack_status": "expedite_requested",
                        })
                    };
                    ("purchase_order", base_po_id.to_string(), ev_id, doc)
                } else {
                    let (mut po, _) =
                        ensure_po_in_event_store(db, &caller.actor, &company, base_po_id)?;
                    let ev = if let Some(ln) = line_no_opt
                        && po.lines.iter().any(|l| l.line_no == ln)
                    {
                        po.reschedule(
                            &[(ln, new_date)],
                            &reason,
                            &caller.actor,
                            db,
                            "mrp-exception",
                        )?
                    } else {
                        po.reschedule_all_lines(
                            new_date,
                            &reason,
                            &caller.actor,
                            db,
                            "mrp-exception",
                        )?
                    };
                    let ev_id = Some(ev.id.to_string());
                    let doc = if let Some(stored) = master_po {
                        let mut updated = stored.data;
                        updated.expected_date = Some(new_date);
                        updated.vendor_confirmed_date = None;
                        updated.vendor_ack_status = Some("unconfirmed".to_string());
                        for line in &mut updated.lines {
                            let open = line.qty_ordered > line.qty_received;
                            let matches_line = line_no_opt.is_none_or(|ln| line.line_no == ln);
                            if open && matches_line {
                                line.vendor_promise_date = Some(new_date);
                                line.vendor_confirmed_date = None;
                            }
                        }
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({
                            "id": base_po_id,
                            "expected_date": new_date,
                            "vendor_confirmed_date": Value::Null,
                            "vendor_ack_status": "unconfirmed",
                        })
                    };
                    ("purchase_order", base_po_id.to_string(), ev_id, doc)
                }
            }
            "cancel" => {
                let is_draft_po = master_po
                    .as_ref()
                    .is_none_or(|m| m.data.status == PurchaseOrderStatus::Draft)
                    && event_po
                        .as_ref()
                        .is_none_or(|p| p.status == PoStatus::Draft);
                let has_buyer_approval = !caller.is_agent
                    && (caller.actor.has_permission(Permission::ApprovePo)
                        || caller.actor.has_permission(Permission::Admin))
                    && caller.actor.can_access_scope(&company, Some(&plant_id));

                if is_draft_po {
                    enforce_tenant_write_any(
                        caller,
                        &company,
                        Some(&plant_id),
                        &[
                            Permission::EditPlanningParams,
                            Permission::ApprovePo,
                            Permission::ManageProcurementMaster,
                            Permission::Admin,
                        ],
                    )?;
                } else if !has_buyer_approval {
                    return Err(MrpError::Forbidden(format!(
                        "Buyer approval (ApprovePo permission) is required to cancel issued purchase order '{base_po_id}'."
                    )));
                }

                let ev_id = if let Some(mut po) = event_po {
                    if has_buyer_approval {
                        let ev = po.cancel(&reason, &caller.actor, db, "mrp-exception")?;
                        Some(ev.id.to_string())
                    } else {
                        if po.status != PoStatus::Draft
                            || !po.receipts.is_empty()
                            || po.lines.iter().any(|l| l.received_qty > Decimal::ZERO)
                        {
                            return Err(MrpError::Validation(format!(
                                "Purchase order '{base_po_id}' cannot be cancelled because it is no longer an unreceived draft."
                            )));
                        }
                        let ev = EventEnvelope::new(
                            company.clone(),
                            Some(plant_id.clone()),
                            &caller.actor.id,
                            "mrp-exception",
                            "po",
                            base_po_id,
                            "po.cancelled",
                            json!({
                                "cancelled_by": caller.actor.id,
                                "reason": reason,
                            }),
                        );
                        let appended = db.append(&[ev])?;
                        appended.first().map(|e| e.id.to_string())
                    }
                } else {
                    if let Some(ref stored) = master_po
                        && (!matches!(
                            stored.data.status,
                            PurchaseOrderStatus::Draft | PurchaseOrderStatus::Issued
                        ) || stored.data.lines.iter().any(|l| l.qty_received > Decimal::ZERO))
                    {
                        return Err(MrpError::Validation(format!(
                            "Purchase order '{base_po_id}' cannot be cancelled from status '{}'.",
                            stored.data.status.as_str()
                        )));
                    }
                    let ev = EventEnvelope::new(
                        company.clone(),
                        Some(plant_id.clone()),
                        &caller.actor.id,
                        "mrp-exception",
                        "po",
                        base_po_id,
                        "po.cancelled",
                        json!({
                            "cancelled_by": caller.actor.id,
                            "reason": reason,
                        }),
                    );
                    let appended = db.append(&[ev])?;
                    appended.first().map(|e| e.id.to_string())
                };
                let doc = if let Some(stored) = master_po {
                    let mut updated = stored.data;
                    updated.status = PurchaseOrderStatus::Cancelled;
                    db.with_writer_tx(|tx| {
                        MasterStore::update(tx, &updated, stored.version)?;
                        Ok(())
                    })?;
                    serde_json::to_value(&updated).unwrap_or(Value::Null)
                } else {
                    json!({ "id": base_po_id, "status": "cancelled" })
                };
                ("purchase_order", base_po_id.to_string(), ev_id, doc)
            }
            _ => unreachable!(),
        };
        ExceptionExecutionOutcome {
            entity_kind: ek,
            resolved_id: rid,
            plant_id: Some(plant_id),
            event_id: eid,
            updated_doc: doc,
            created_order_id: None,
            planned_order: None,
            work_order: None,
            purchase_order: None,
            stock_transfer_order: None,
        }
    } else {
        let mut ops = OpsEngine::new("mrp-exception");
        ops.replay_orders_from_store(db, Some(&company))?;
        let wo_key = WorkOrderId::new(ref_id);
        let event_wo = ops.work_order(&wo_key).cloned();
        let master_wo = db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<WorkOrderRecord>(conn, ref_id)
        })?;

        if event_wo.is_some() || master_wo.is_some() {
            let plant_id = event_wo
                .as_ref()
                .map(|w| w.plant.clone())
                .or_else(|| master_wo.as_ref().map(|m| m.data.plant_id.clone()))
                .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));
            enforce_tenant_write_any(
                caller,
                &company,
                Some(&plant_id),
                &[Permission::ReleaseProduction, Permission::EditPlanningParams],
            )?;

            let (ek, rid, eid, doc) = match action_norm.as_str() {
                "create_order" => {
                    return Err(MrpError::Validation(format!(
                        "Work order '{ref_id}' already exists; create_order applies to shortages or planned orders"
                    )));
                }
                "expedite" | "defer" | "reschedule" => {
                    let new_due = target_date.ok_or_else(|| {
                        MrpError::Validation(format!(
                            "{action_norm} on WO '{ref_id}' requires target_date (YYYY-MM-DD)"
                        ))
                    })?;
                    let (old_start, old_due) = event_wo
                        .as_ref()
                        .map(|w| (w.planned_start, w.planned_due))
                        .or_else(|| {
                            master_wo
                                .as_ref()
                                .map(|m| (m.data.start_date, m.data.due_date))
                        })
                        .unwrap_or((new_due, new_due));
                    let span_days = (old_due - old_start).num_days().max(0);
                    let new_start = new_due - Duration::days(span_days);

                    let ev_id = if event_wo.is_some() {
                        let outcome = ops.reschedule_work_order(
                            db,
                            &caller.actor,
                            &wo_key,
                            new_start,
                            new_due,
                            &reason,
                        )?;
                        outcome.events.first().map(|e| e.id.to_string())
                    } else {
                        let ev = EventEnvelope::new(
                            company.clone(),
                            Some(plant_id.clone()),
                            &caller.actor.id,
                            "mrp-exception",
                            "wo",
                            ref_id,
                            "wo.rescheduled",
                            json!({
                                "record": {
                                    "work_order_id": ref_id,
                                    "previous_planned_start": old_start,
                                    "previous_planned_due": old_due,
                                    "new_planned_start": new_start,
                                    "new_planned_due": new_due,
                                    "reason": reason,
                                    "rescheduled_by": caller.actor.id,
                                }
                            }),
                        );
                        let appended = db.append(&[ev])?;
                        appended.first().map(|e| e.id.to_string())
                    };
                    let doc = if let Some(stored) = master_wo {
                        let mut updated = stored.data;
                        updated.start_date = new_start;
                        updated.due_date = new_due;
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({ "id": ref_id, "start_date": new_start, "due_date": new_due })
                    };
                    ("work_order", ref_id.to_string(), ev_id, doc)
                }
                "cancel" => {
                    let today = Utc::now().date_naive();
                    let ev_id = if event_wo.is_some() {
                        let outcome =
                            ops.cancel_work_order(db, &caller.actor, &wo_key, today, &reason)?;
                        outcome.events.first().map(|e| e.id.to_string())
                    } else {
                        let ev = EventEnvelope::new(
                            company.clone(),
                            Some(plant_id.clone()),
                            &caller.actor.id,
                            "mrp-exception",
                            "wo",
                            ref_id,
                            "wo.cancelled",
                            json!({
                                "cancellation": {
                                    "work_order_id": ref_id,
                                    "cancelled_date": today,
                                    "reason": reason,
                                    "actor_id": caller.actor.id,
                                }
                            }),
                        );
                        let appended = db.append(&[ev])?;
                        appended.first().map(|e| e.id.to_string())
                    };
                    let doc = if let Some(stored) = master_wo {
                        let mut updated = stored.data;
                        updated.status = MasterWorkOrderStatus::Cancelled;
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({ "id": ref_id, "status": "cancelled" })
                    };
                    ("work_order", ref_id.to_string(), ev_id, doc)
                }
                _ => unreachable!(),
            };
            ExceptionExecutionOutcome {
                entity_kind: ek,
                resolved_id: rid,
                plant_id: Some(plant_id),
                event_id: eid,
                updated_doc: doc,
                created_order_id: None,
                planned_order: None,
                work_order: None,
                purchase_order: None,
                stock_transfer_order: None,
            }
        } else if let Some(stored_plo) = db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<PlannedOrderRecord>(conn, ref_id)
        })? {
            enforce_tenant_write_any(
                caller,
                &company,
                Some(&stored_plo.data.plant_id),
                &[
                    Permission::EditPlanningParams,
                    Permission::ReleaseProduction,
                    Permission::ManageMasterData,
                ],
            )?;
            if action_norm == "create_order" {
                let (hydrated, live_out) =
                    load_live_mrp(&mut live_mrp_cache, db, &company, planning_date)?;
                convert_planned_order_for_exception(
                    db,
                    caller,
                    hydrated,
                    live_out,
                    &stored_plo.data,
                    planning_date,
                )?
            } else {
                let mut updated = stored_plo.data;
                match action_norm.as_str() {
                    "cancel" => {
                        updated.status = PlannedOrderStatus::Cancelled;
                        updated.firmed = false;
                    }
                    "expedite" | "defer" | "reschedule" => {
                        let item_lead = lookup_item_lead_time_days(
                            db,
                            &updated.part_id,
                            &updated.plant_id,
                            updated.kind,
                        );
                        let cal = resolve_plant_calendar(
                            db,
                            live_mrp_cache.as_ref().map(|(h, _)| h),
                            &updated.plant_id,
                            planning_date,
                        );
                        let (new_start, new_due) = compute_planned_order_reschedule_dates(
                            action_norm.as_str(),
                            updated.start_date,
                            updated.due_date,
                            planning_date,
                            target_date,
                            item_lead,
                            &cal,
                            ref_id,
                        )?;
                        target_date = Some(new_due);
                        updated.start_date = new_start;
                        updated.due_date = new_due;
                        updated.firmed = true;
                        updated.status = PlannedOrderStatus::Firmed;
                    }
                    _ => unreachable!(),
                }
                let plo_plant = updated.plant_id.clone();
                db.with_writer_tx(|tx| {
                    MasterStore::update(tx, &updated, stored_plo.version)?;
                    Ok(())
                })?;
                let plo_val = serde_json::to_value(&updated).unwrap_or(Value::Null);
                ExceptionExecutionOutcome {
                    entity_kind: "planned_order",
                    resolved_id: ref_id.to_string(),
                    plant_id: Some(plo_plant),
                    event_id: None,
                    updated_doc: plo_val.clone(),
                    created_order_id: None,
                    planned_order: Some(plo_val),
                    work_order: None,
                    purchase_order: None,
                    stock_transfer_order: None,
                }
            }
        } else {
            let is_plo_ref = ref_id.len() >= 4 && ref_id[..4].eq_ignore_ascii_case("PLO-");
            let (hydrated, live_out) =
                load_live_mrp(&mut live_mrp_cache, db, &company, planning_date)?;
            let live_plo = live_out
                .planned_orders
                .iter()
                .find(|p| p.id == ref_id)
                .or_else(|| {
                    if !is_plo_ref {
                        return None;
                    }
                    let pid = req_part_opt.as_ref()?;
                    live_out.planned_orders.iter().find(|p| {
                        &p.part_id == pid
                            && req_plant_opt.as_ref().is_none_or(|pl| &p.plant == pl)
                    })
                });

            if let Some(plo) = live_plo {
                enforce_tenant_write_any(
                    caller,
                    &company,
                    Some(&plo.plant),
                    &[
                        Permission::EditPlanningParams,
                        Permission::ReleaseProduction,
                        Permission::ManageMasterData,
                    ],
                )?;
                let is_sub = live_out
                    .subcontract_orders
                    .iter()
                    .any(|s| s.planned_order_id == plo.id);
                let mut rec = PlannedOrderRecord {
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
                    qty: if action_norm == "create_order" {
                        req_qty_opt.map_or(plo.qty, |q| q.max(plo.qty))
                    } else {
                        plo.qty
                    },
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
                };
                match action_norm.as_str() {
                    "cancel" => {
                        rec.status = PlannedOrderStatus::Cancelled;
                        rec.firmed = false;
                        db.with_writer_tx(|tx| {
                            MasterStore::create(tx, &rec)?;
                            Ok(())
                        })?;
                        let plo_val = serde_json::to_value(&rec).unwrap_or(Value::Null);
                        ExceptionExecutionOutcome {
                            entity_kind: "planned_order",
                            resolved_id: rec.id.clone(),
                            plant_id: Some(rec.plant_id),
                            event_id: None,
                            updated_doc: plo_val.clone(),
                            created_order_id: None,
                            planned_order: Some(plo_val),
                            work_order: None,
                            purchase_order: None,
                            stock_transfer_order: None,
                        }
                    }
                    "expedite" | "defer" | "reschedule" => {
                        let resolved_target = target_date.or_else(|| {
                            find_matching_live_exception(
                                &live_out.exceptions,
                                &plo.id,
                                Some(&plo.plant),
                                Some(&plo.part_id),
                                req_code_opt,
                            )
                            .and_then(|e| e.recommended_date)
                        });
                        let (_, _, item_lead) =
                            resolve_item_planned_order_spec(hydrated, &rec.part_id, &rec.plant_id);
                        let cal =
                            resolve_plant_calendar(db, Some(hydrated), &rec.plant_id, planning_date);
                        let (new_start, new_due) = compute_planned_order_reschedule_dates(
                            action_norm.as_str(),
                            rec.start_date,
                            rec.due_date,
                            planning_date,
                            resolved_target,
                            item_lead,
                            &cal,
                            &plo.id,
                        )?;
                        target_date = Some(new_due);
                        rec.start_date = new_start;
                        rec.due_date = new_due;
                        rec.firmed = true;
                        rec.status = PlannedOrderStatus::Firmed;
                        db.with_writer_tx(|tx| {
                            MasterStore::create(tx, &rec)?;
                            Ok(())
                        })?;
                        let plo_val = serde_json::to_value(&rec).unwrap_or(Value::Null);
                        ExceptionExecutionOutcome {
                            entity_kind: "planned_order",
                            resolved_id: rec.id.clone(),
                            plant_id: Some(rec.plant_id),
                            event_id: None,
                            updated_doc: plo_val.clone(),
                            created_order_id: Some(rec.id.clone()),
                            planned_order: Some(plo_val),
                            work_order: None,
                            purchase_order: None,
                            stock_transfer_order: None,
                        }
                    }
                    "create_order" => {
                        if let Some(d) = target_date {
                            let (_, _, item_lead) = resolve_item_planned_order_spec(
                                hydrated,
                                &rec.part_id,
                                &rec.plant_id,
                            );
                            let cal = resolve_plant_calendar(
                                db,
                                Some(hydrated),
                                &rec.plant_id,
                                planning_date,
                            );
                            let eff_lead = if item_lead > 0 {
                                item_lead
                            } else {
                                cal.working_days_between(rec.start_date, rec.due_date).max(0)
                            };
                            let (new_start, new_due) =
                                clamp_order_dates_working_days(d, planning_date, eff_lead, &cal);
                            rec.start_date = new_start;
                            rec.due_date = new_due;
                            target_date = Some(new_due);
                        }
                        db.with_writer_tx(|tx| {
                            MasterStore::create(tx, &rec)?;
                            Ok(())
                        })?;
                        convert_planned_order_for_exception(
                            db,
                            caller,
                            hydrated,
                            live_out,
                            &rec,
                            planning_date,
                        )?
                    }
                    _ => unreachable!(),
                }
            } else if action_norm == "create_order"
                && let Some(part_id) = req_part_opt.clone()
            {
                let plant_id = req_plant_opt
                    .clone()
                    .unwrap_or_else(|| hydrated.default_plant.clone());
                enforce_tenant_write_any(
                    caller,
                    &company,
                    Some(&plant_id),
                    PERMS_MRP_EXCEPTION_EXECUTE,
                )?;
                let qty = req_qty_opt.unwrap_or(Decimal::ONE);
                let raw_due = target_date.unwrap_or(planning_date);
                let (plo_kind, source_plant, lead_days) =
                    resolve_item_planned_order_spec(hydrated, &part_id, &plant_id);
                let cal = resolve_plant_calendar(db, Some(hydrated), &plant_id, planning_date);
                let (start_date, due_date) =
                    clamp_order_dates_working_days(raw_due, planning_date, lead_days, &cal);
                target_date = Some(due_date);
                let seq = db.next_sequence("PLO-EXC")?;
                let plo_id = format!("PLO-EXC-{seq:06}");
                let plo_rec = PlannedOrderRecord {
                    id: plo_id,
                    company: company.clone(),
                    plant_id,
                    part_id,
                    segment: None,
                    kind: plo_kind,
                    qty,
                    start_date,
                    due_date,
                    firmed: true,
                    root_pegging_ref: Some(ref_id.to_string()),
                    source_plant,
                    status: PlannedOrderStatus::Firmed,
                    converted_ref: None,
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &plo_rec)?;
                    Ok(())
                })?;
                convert_planned_order_for_exception(
                    db,
                    caller,
                    hydrated,
                    live_out,
                    &plo_rec,
                    planning_date,
                )?
            } else {
                return Err(MrpError::NotFound(format!(
                    "Could not find order {ref_id}. Refresh Planning to see the current orders."
                )));
            }
        }
    };

    let resolved_plant = outcome
        .plant_id
        .as_ref()
        .or(req_plant_opt.as_ref())
        .map(PlantId::as_str);
    let triage_key = build_omdu_triage_key(resolved_plant, req_code_opt, ref_id);
    let triage_row = MrpExceptionTriageRow {
        company: company.clone(),
        exception_key: triage_key,
        status: "resolved".to_string(),
        note: Some(format!("Executed {action_norm}: {reason}")),
        updated_by: caller.actor.id.clone(),
        updated_at: Utc::now().to_rfc3339(),
    };
    let _ = db.upsert_mrp_exception_triage(&triage_row);

    let event = json!({
        "kind": "mrp.exception_executed",
        "company": company.as_str(),
        "action": action_norm,
        "entity_kind": outcome.entity_kind,
        "reference_id": outcome.resolved_id,
        "created_order_id": outcome.created_order_id,
        "target_date": target_date,
        "actor": caller.actor.id,
    });

    let mut resp = serde_json::Map::new();
    resp.insert("executed".to_string(), json!(true));
    resp.insert("status".to_string(), json!("executed"));
    resp.insert("action".to_string(), json!(action_norm));
    resp.insert("entity_kind".to_string(), json!(outcome.entity_kind));
    resp.insert("order_kind".to_string(), json!(outcome.entity_kind));
    resp.insert("reference_id".to_string(), json!(outcome.resolved_id));
    if let Some(created_id) = outcome.created_order_id {
        resp.insert("created_order_id".to_string(), json!(created_id));
    }
    if let Some(plo) = outcome.planned_order {
        resp.insert("planned_order".to_string(), plo);
    }
    if let Some(wo) = outcome.work_order {
        resp.insert("work_order".to_string(), wo);
    }
    if let Some(po) = outcome.purchase_order {
        resp.insert("purchase_order".to_string(), po);
    }
    if let Some(sto) = outcome.stock_transfer_order {
        resp.insert("stock_transfer_order".to_string(), sto);
    }
    resp.insert("target_date".to_string(), json!(target_date));
    resp.insert("event_id".to_string(), json!(outcome.event_id));
    resp.insert("triage".to_string(), json!(triage_row));
    resp.insert("document".to_string(), outcome.updated_doc);

    Ok(MrpOutcome {
        data: Value::Object(resp),
        events: vec![event],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use bomcad_erp_core::{Actor, Currency, Unit, VendorId};
    use bomcad_master::{
        BusinessProfile, CompanyRecord, PlantMrpSettings, PoLineRecord, PostalAddress,
    };

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn seed_basic_tenant(db: &TenantDb, co: &CompanyCode) {
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Planning Co".into(),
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
            for (pid, name) in [("P100", "Milwaukee"), ("P200", "Stuttgart")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: co.clone(),
                        name: name.into(),
                        address: PostalAddress::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            let mut plant_mrp = BTreeMap::new();
            plant_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    lead_time_days: 7,
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("SHAFT-10"),
                    company: co.clone(),
                    sku: "SHAFT-10".into(),
                    name: "Drive Shaft".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::from(15),
                    default_sell_price: Decimal::from(40),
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
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            Ok(())
        })
        .expect("seed planning tenant");
    }

    #[test]
    fn reschedule_uses_working_days_without_weekend_inflation() {
        let cal = BusinessCalendar::standard_mon_fri("STD");
        let plan_date = d(2026, 12, 14); // Monday
        // Past-due order spanning 7 working days across two weekends (11 calendar days).
        let (new_start, new_due) = compute_planned_order_reschedule_dates(
            "reschedule",
            d(2026, 12, 10),
            d(2026, 12, 21),
            plan_date,
            Some(plan_date),
            7,
            &cal,
            "PLO-1",
        )
        .expect("reschedule past-due order");
        assert_eq!(new_start, d(2026, 12, 14));
        assert_eq!(new_due, d(2026, 12, 23));

        // When item lead time is 0, fallback uses working days between cur_start and cur_due (7).
        let (fb_start, fb_due) = compute_planned_order_reschedule_dates(
            "expedite",
            d(2026, 12, 10),
            d(2026, 12, 21),
            plan_date,
            None,
            0,
            &cal,
            "PLO-1",
        )
        .expect("fallback working-day span");
        assert_eq!(fb_start, d(2026, 12, 14));
        assert_eq!(fb_due, d(2026, 12, 23));

        // Deferring into the future subtracts 7 working days from the target date.
        let (def_start, def_due) = compute_planned_order_reschedule_dates(
            "defer",
            d(2026, 12, 14),
            d(2026, 12, 23),
            plan_date,
            Some(d(2027, 1, 14)),
            7,
            &cal,
            "PLO-1",
        )
        .expect("defer order");
        assert_eq!(def_start, d(2027, 1, 5));
        assert_eq!(def_due, d(2027, 1, 14));
    }

    #[test]
    fn bucket_create_order_clamps_start_date_and_writes_plant_scoped_triage_key() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        seed_basic_tenant(&db, &co);
        let caller = MrpCaller {
            actor: Actor::system_admin("planner"),
            is_agent: false,
        };

        let out = execute_exception(
            &db,
            &caller,
            ExecuteExceptionRequest {
                company: Some("US01".into()),
                exception_code: Some("shortage".into()),
                reference_id: "BUCKET-2026-12-14".into(),
                action: "create_order".into(),
                target_date: None,
                reason: None,
                part_id: Some("SHAFT-10".into()),
                plant: Some("P100".into()),
                quantity: Some(json!("10")),
                planning_date: Some("2026-12-14".into()),
            },
        )
        .expect("execute bucket create_order");

        assert_eq!(out.data["planned_order"]["start_date"], "2026-12-14");
        assert_eq!(out.data["planned_order"]["due_date"], "2026-12-23");
        assert_eq!(
            out.data["triage"]["exception_key"],
            "P100:shortage:BUCKET-2026-12-14"
        );
    }

    #[test]
    fn plant_scoped_triage_keys_isolate_plants_and_preserve_unprefixed_keys() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        seed_basic_tenant(&db, &co);
        let caller = MrpCaller {
            actor: Actor::system_admin("planner"),
            is_agent: false,
        };

        let k_p100 = build_omdu_triage_key(Some("P100"), Some("shortage"), "BUCKET-2026-12-14");
        let k_p200 = build_omdu_triage_key(Some("P200"), Some("shortage"), "BUCKET-2026-12-14");
        assert_eq!(k_p100, "P100:shortage:BUCKET-2026-12-14");
        assert_eq!(k_p200, "P200:shortage:BUCKET-2026-12-14");
        assert_ne!(k_p100, k_p200);
        assert!(triage_key_matches_exception(
            &k_p100,
            Some("P100"),
            Some("shortage"),
            "BUCKET-2026-12-14"
        ));
        assert!(!triage_key_matches_exception(
            &k_p200,
            Some("P100"),
            Some("shortage"),
            "BUCKET-2026-12-14"
        ));
        assert!(triage_key_matches_exception(
            "shortage:BUCKET-2026-12-14",
            Some("P100"),
            Some("shortage"),
            "BUCKET-2026-12-14"
        ));

        for key in [&k_p100, &k_p200, &"shortage:BUCKET-2026-06-15".to_string()] {
            save_exception_triage(
                &db,
                &caller,
                SaveTriageRequest {
                    company: Some("US01".into()),
                    exception_key: key.clone(),
                    status: "acknowledged".into(),
                    note: None,
                },
            )
            .expect("save triage");
        }

        let p100_list = list_exception_triage(
            &db,
            &caller,
            &TriageQuery {
                company: Some("US01".into()),
                plant: Some("P100".into()),
            },
        )
        .expect("list P100 triage");
        let keys: Vec<&str> = p100_list["triage"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["exception_key"].as_str())
            .collect();
        assert!(keys.contains(&"P100:shortage:BUCKET-2026-12-14"));
        assert!(keys.contains(&"shortage:BUCKET-2026-06-15"));
        assert!(!keys.contains(&"P200:shortage:BUCKET-2026-12-14"));
    }

    #[test]
    fn po_defer_and_reschedule_clear_stale_vendor_confirmed_date_for_mrp_refresh() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        seed_basic_tenant(&db, &co);

        let po_line = |line_no: u32, qty_ord: i64, qty_rec: i64, conf: NaiveDate| PoLineRecord {
            line_no,
            item_id: PartId::new("SHAFT-10"),
            description: "Drive Shaft".into(),
            unit_cost: Decimal::from(15),
            unit: Unit::Ea,
            qty_ordered: Decimal::from(qty_ord),
            qty_received: Decimal::from(qty_rec),
            require_mtr_cert: false,
            item_category: "stock".into(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: Some(conf),
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date: Some(conf),
        };

        let stale = d(2026, 12, 20);
        let closed_dt = d(2026, 12, 10);
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PurchaseOrderRecord {
                    id: "PO-CONF-1".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P100"),
                    vendor_id: VendorId::new("V-1"),
                    order_date: d(2026, 12, 1),
                    expected_date: Some(stale),
                    currency: Currency::USD,
                    is_subcontract: false,
                    parent_wo_id: None,
                    status: PurchaseOrderStatus::Issued,
                    lines: vec![po_line(1, 10, 0, stale), po_line(2, 5, 5, closed_dt)],
                    landed_cost_charges: Vec::new(),
                    required_date: None,
                    vendor_confirmed_date: Some(stale),
                    vendor_ack_status: Some("confirmed".into()),
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed confirmed PO");

        let caller = MrpCaller {
            actor: Actor::system_admin("planner"),
            is_agent: false,
        };
        let new_dt = d(2027, 1, 5);
        execute_exception(
            &db,
            &caller,
            ExecuteExceptionRequest {
                company: Some("US01".into()),
                exception_code: Some("15".into()),
                reference_id: "PO-CONF-1".into(),
                action: "defer".into(),
                target_date: Some("2027-01-05".into()),
                reason: Some("Push out excess supply".into()),
                part_id: None,
                plant: Some("P100".into()),
                quantity: None,
                planning_date: Some("2026-12-14".into()),
            },
        )
        .expect("defer PO");

        let updated = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-CONF-1"))
            .expect("read PO")
            .expect("PO exists")
            .data;
        assert_eq!(updated.expected_date, Some(new_dt));
        assert_eq!(updated.vendor_confirmed_date, None);
        assert_eq!(updated.vendor_ack_status.as_deref(), Some("unconfirmed"));
        assert_eq!(updated.lines[0].vendor_promise_date, Some(new_dt));
        assert_eq!(updated.lines[0].vendor_confirmed_date, None);
        assert_eq!(updated.lines[1].vendor_confirmed_date, Some(closed_dt));

        let hydrated = hydrate_live_tenant_mrp(&db, &co, Some("P100"), d(2026, 12, 14), None)
            .expect("hydrate after defer");
        let rcpt = hydrated
            .mrp_input
            .scheduled_receipts
            .iter()
            .find(|r| r.id == "PO-CONF-1-L1")
            .expect("rescheduled PO receipt");
        assert_eq!(rcpt.due_date, new_dt);
    }
}
