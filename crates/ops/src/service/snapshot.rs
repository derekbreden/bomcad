use bomcad_erp_core::{
    CompanyCode, EventFilter, EventStore, FiscalPeriod, InMemoryEventStore,
};
use bomcad_master::{MasterStore, RoutingRecord, WorkCenterRecord};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;

use crate::engine::OpsEngine;
use crate::routing::RoutingId;
use crate::service::hydration::hydrate_ops_engine_from_store;
use crate::service::{OpsServiceError, OpsServiceResult};

/// Hydrates an [`OpsEngine`] and computes `wo:{wo_id_str}` stream version from ONE single
/// consistent snapshot of the company's event log, preventing TOCTOU races between replay and
/// optimistic concurrency checks.
pub fn hydrate_ops_engine_snapshot(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
    wo_id_str: &str,
) -> OpsServiceResult<(OpsEngine, u64)> {
    let snapshot = InMemoryEventStore::fork_from(db)?;
    let wo_version = snapshot
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("wo".to_string()),
            aggregate_id: Some(wo_id_str.to_string()),
            ..Default::default()
        })?
        .len() as u64;
    let ops = hydrate_ops_engine_from_store(db, &snapshot, company, writer_id)?;
    Ok((ops, wo_version))
}

/// Refreshes `wo_version` only when `ensure_wo_in_ops` backfilled a previously missing WO stream.
pub fn refresh_wo_version_if_backfilled(
    db: &TenantDb,
    company: &CompanyCode,
    wo_id_str: &str,
    had_wo_in_ops: bool,
    prior_version: u64,
) -> OpsServiceResult<u64> {
    if had_wo_in_ops {
        return Ok(prior_version);
    }
    Ok(db
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("wo".to_string()),
            aggregate_id: Some(wo_id_str.to_string()),
            ..Default::default()
        })?
        .len() as u64)
}

/// Rejects shop-floor confirmations dated inside a closed fiscal period, even when no labor or
/// machine journal entry is posted.
pub fn check_open_period_for_ops(
    db: &TenantDb,
    company: &CompanyCode,
    date: NaiveDate,
) -> OpsServiceResult<()> {
    let period = FiscalPeriod::from_date(date);
    db.with_reader(|conn| bomcad_erp_core::check_open_period_for_sqlite(conn, company, period))?;
    Ok(())
}

/// Requires an approved master `RoutingRecord` and `WorkCenterRecord` before capitalizing labor
/// or machine overhead into WIP (`1310`) / applied overhead (`5200`).
pub fn require_approved_work_center_for_costing(
    db: &TenantDb,
    company: &CompanyCode,
    ops: &OpsEngine,
    routing_id: &RoutingId,
    seq: u32,
) -> OpsServiceResult<()> {
    let routing = ops.routing(routing_id).ok_or_else(|| {
        OpsServiceError::Validation(format!(
            "Routing '{}' is not configured; define an approved routing and work-center rates before posting labor or machine costs.",
            routing_id
        ))
    })?;
    let op = routing
        .operations
        .iter()
        .find(|o| o.seq == seq)
        .ok_or_else(|| {
            OpsServiceError::Validation(format!(
                "Operation seq {seq} not found on routing '{}'",
                routing_id
            ))
        })?;
    let master_routing_ok = db.with_reader(|conn| {
        Ok(MasterStore::get::<RoutingRecord>(conn, routing_id.as_str())?
            .is_some_and(|r| &r.data.company == company))
    })?;
    if !master_routing_ok {
        return Err(OpsServiceError::Validation(format!(
            "Routing '{}' is not an approved master routing for company '{}'; configure its master routing and work-center rates before posting labor or machine costs.",
            routing_id, company
        )));
    }
    let wc_id = op.work_center_id.as_str();
    let master_wc_ok = db.with_reader(|conn| {
        Ok(MasterStore::get::<WorkCenterRecord>(conn, wc_id)?
            .is_some_and(|r| &r.data.company == company))
    })?;
    if !master_wc_ok {
        return Err(OpsServiceError::Validation(format!(
            "Work center '{wc_id}' is missing from master data for company '{company}'; configure its approved labor and overhead rates before posting labor or machine costs."
        )));
    }
    Ok(())
}
