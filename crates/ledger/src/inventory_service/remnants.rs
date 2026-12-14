//! Discrete bar-stock remnant receipt, saw-kerf cutting, and balance queries.

use bomcad_erp_core::Permission;
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    BarRemnantRecord, CutBlanksRequest, ReceiveBarRequest, RemnantLedger, RemnantService,
    RemnantStatus,
};

use super::{
    LedgerCaller, LedgerOutcome, LedgerServiceError, LedgerServiceResult, company_currency,
    default_plant_for_company, enforce_read, enforce_write, resolve_company_code,
};

#[derive(Debug, Default, Deserialize)]
pub struct RemnantsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub available_only: bool,
}

pub fn list_remnants(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    query: &RemnantsQuery,
) -> LedgerServiceResult<Value> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(caller, &company)?;

    let ledger = RemnantLedger::project_from_store(db, &company)?;
    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let part_filter = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let remnants: Vec<&BarRemnantRecord> = ledger
        .all()
        .filter(|r| caller.actor.can_access_scope(&r.company, Some(&r.plant)))
        .filter(|r| plant_filter.is_none_or(|pl| r.plant.as_str() == pl))
        .filter(|r| part_filter.is_none_or(|pt| r.part_id.as_str() == pt))
        .filter(|r| !query.available_only || r.status == RemnantStatus::Available)
        .collect();

    Ok(json!({
        "company": company.as_str(),
        "count": remnants.len(),
        "total_remaining_value": ledger.total_remaining_value().to_string(),
        "remnants": remnants,
    }))
}

pub fn receive_remnant(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    mut payload: Value,
) -> LedgerServiceResult<LedgerOutcome> {
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(db, caller.actor, req_co.as_deref())?;
    let default_plant = default_plant_for_company(db, &company)?;
    let currency = company_currency(db, &company)?;

    if let Some(obj) = payload.as_object_mut() {
        obj.entry("company")
            .or_insert_with(|| Value::String(company.as_str().to_string()));
        obj.entry("plant")
            .or_insert_with(|| Value::String(default_plant.as_str().to_string()));
        obj.entry("currency")
            .or_insert_with(|| serde_json::to_value(currency).unwrap_or(Value::String("USD".into())));
        obj.entry("posting_date")
            .or_insert_with(|| Value::String(Utc::now().date_naive().to_string()));
        obj.entry("reference")
            .or_insert_with(|| Value::String("BAR-RCV".to_string()));
    }

    let req: ReceiveBarRequest = serde_json::from_value(payload).map_err(|e| {
        LedgerServiceError::Validation(format!("invalid remnant receive payload: {e}"))
    })?;
    enforce_write(caller, &req.company, Some(&req.plant), Permission::PostStock)?;

    let res = RemnantService::receive_bar(db, caller.actor, "remnants-service", req)?;

    Ok(LedgerOutcome::with_event(
        json!({
            "remnant": res.remnant,
            "event_id": res.event.id,
            "journal_event_id": res.journal_event.id,
            "journal_entry": res.journal_entry,
        }),
        json!({
            "kind": "stock.remnant_received",
            "company": res.remnant.company.as_str(),
            "remnant_id": res.remnant.remnant_id,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn cut_remnant(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    mut payload: Value,
) -> LedgerServiceResult<LedgerOutcome> {
    let req_co = payload
        .get("company")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let company = resolve_company_code(db, caller.actor, req_co.as_deref())?;

    if let Some(obj) = payload.as_object_mut() {
        obj.entry("company")
            .or_insert_with(|| Value::String(company.as_str().to_string()));
        obj.entry("posting_date")
            .or_insert_with(|| Value::String(Utc::now().date_naive().to_string()));
        obj.entry("reference")
            .or_insert_with(|| Value::String("BAR-CUT".to_string()));
    }

    let req: CutBlanksRequest = serde_json::from_value(payload)
        .map_err(|e| LedgerServiceError::Validation(format!("invalid remnant cut payload: {e}")))?;

    let ledger = RemnantLedger::project_from_store(db, &req.company)?;
    let existing_plant = ledger.get(&req.remnant_id).map(|r| r.plant.clone());
    enforce_write(
        caller,
        &req.company,
        existing_plant.as_ref(),
        Permission::PostStock,
    )?;

    let res = RemnantService::cut_blanks(db, caller.actor, "remnants-service", req)?;

    Ok(LedgerOutcome::with_event(
        json!({
            "remnant": res.remnant,
            "total_consumed_in": res.total_consumed_in.to_string(),
            "cut_value": res.cut_value,
            "cut_event_id": res.cut_event.id,
            "cut_journal_entry": res.cut_journal_entry,
            "stub_scrapped": res.auto_scrapped_stub,
            "stub_scrap_journal_entry": res.scrap_journal_entry,
        }),
        json!({
            "kind": "stock.remnant_cut",
            "company": res.remnant.company.as_str(),
            "remnant_id": res.remnant.remnant_id,
            "remaining_length_in": res.remnant.remaining_length_in.to_string(),
            "status": res.remnant.status,
            "actor": caller.actor.id,
        }),
    ))
}
