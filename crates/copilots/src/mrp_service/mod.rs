//! Live Multi-Plant MRP II, Finite-Capacity CM25 APS, Exception Triage/Execution,
//! Forked What-If Simulation, and Planned Order Lifecycle application service.

pub mod cm25;
pub mod exceptions;
pub mod planned_orders;
pub mod planning;

use bomcad_erp_core::{Actor, Authorizer, CompanyCode, ErpError, Permission, PlantId};
use bomcad_master::{MasterStore, PurchaseOrderRecord, PurchaseOrderStatus, has_master_schema};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{GoodsReceiptLineInput, GoodsReceiptRequest, PoLine, PoStatus, PurchaseOrder};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::Value;
use thiserror::Error;

pub use cm25::{Cm25Query, DispatchCm25Request, dispatch_cm25, get_cm25};
pub use exceptions::{
    ExecuteExceptionRequest, SaveTriageRequest, TriageQuery, execute_exception,
    list_exception_triage, save_exception_triage,
};
pub use planned_orders::{
    BatchConvertItem, BatchConvertPlannedOrdersRequest, ConvertPlannedOrderRequest,
    FirmPlannedOrderRequest, SplitPlannedOrderRequest, batch_convert_planned_orders,
    convert_planned_order, firm_planned_order, split_planned_order, unfirm_planned_order,
};
pub use planning::{
    Md04Query, Md07Query, PeggingQuery, RunMrpRequest, WhatIfRequest, get_md04, get_md07,
    get_pegging, run_mrp, run_what_if,
};

pub const PERMS_MRP_RUN: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::ReleaseProduction,
    Permission::ManageMasterData,
    Permission::Admin,
];
pub const PERMS_CM25_DISPATCH: &[Permission] = &[Permission::ReleaseProduction];
pub const PERMS_MRP_EXCEPTION_EXECUTE: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::ApprovePo,
    Permission::ManageProcurementMaster,
    Permission::ReleaseProduction,
    Permission::ManageMasterData,
    Permission::Admin,
];

/// Typed error returned by MRP service operations.
#[derive(Debug, Error)]
pub enum MrpError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Internal(String),
}

impl From<ErpError> for MrpError {
    fn from(err: ErpError) -> Self {
        match err {
            ErpError::Validation(msg) => Self::Validation(msg),
            ErpError::Unauthorized { .. } => Self::Forbidden(err.to_string()),
            ErpError::NotFound(msg) => Self::NotFound(msg),
            ErpError::ConcurrencyConflict { .. } | ErpError::ClosedPeriod { .. } => {
                Self::Conflict(err.to_string())
            }
            ErpError::CurrencyMismatch { .. }
            | ErpError::InvalidCurrency(_)
            | ErpError::MissingFxRate { .. }
            | ErpError::DimensionMismatch { .. }
            | ErpError::UnknownUnit(_)
            | ErpError::UnbalancedJournal { .. } => Self::Validation(err.to_string()),
            other => Self::Internal(other.to_string()),
        }
    }
}

pub type MrpResult<T> = Result<T, MrpError>;

/// Authenticated caller context passed into MRP service operations.
#[derive(Debug, Clone)]
pub struct MrpCaller {
    pub actor: Actor,
    pub is_agent: bool,
}

/// Outcome returned by mutating MRP operations containing JSON response data and
/// tenant live-stream notifications to publish.
#[derive(Debug, Clone)]
pub struct MrpOutcome {
    pub data: Value,
    pub events: Vec<Value>,
}

pub(crate) fn enforce_tenant_read(caller: &MrpCaller, company: &CompanyCode) -> MrpResult<()> {
    if !caller.actor.has_permission(Permission::ReadAll) {
        return Err(MrpError::Forbidden("Read permission required".into()));
    }
    if !caller.actor.can_access_scope(company, None) {
        return Err(MrpError::Forbidden(format!(
            "insufficient company scope for '{}'",
            company.as_str()
        )));
    }
    Ok(())
}

pub(crate) fn enforce_tenant_write(
    caller: &MrpCaller,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permission: Permission,
) -> MrpResult<()> {
    if caller.is_agent {
        return Err(MrpError::Forbidden(
            "agent tokens are read-only on MRP write endpoints; submit a proposal instead".into(),
        ));
    }
    Authorizer::check(&caller.actor, permission, company, plant)?;
    Ok(())
}

pub(crate) fn enforce_tenant_write_any(
    caller: &MrpCaller,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permissions: &[Permission],
) -> MrpResult<()> {
    if caller.is_agent {
        return Err(MrpError::Forbidden(
            "agent tokens are read-only on MRP write endpoints; submit a proposal instead".into(),
        ));
    }
    if !caller.actor.can_access_scope(company, plant) {
        return Err(MrpError::Forbidden(format!(
            "insufficient company/plant scope for '{}'",
            company.as_str()
        )));
    }
    if !permissions
        .iter()
        .any(|perm| caller.actor.has_permission(*perm))
    {
        return Err(MrpError::Forbidden(
            "actor lacks required permission for this MRP operation".into(),
        ));
    }
    Ok(())
}

pub(crate) fn parse_planning_date(raw: Option<&str>) -> MrpResult<NaiveDate> {
    match raw.map(str::trim) {
        None | Some("") => Ok(bomcad_erp_core::calendar::business_date(Utc::now(), None)),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            MrpError::Validation(format!(
                "invalid planning_date '{s}'; expected YYYY-MM-DD"
            ))
        }),
    }
}

pub(crate) fn parse_required_date(raw: &str, field: &str) -> MrpResult<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .map_err(|_| MrpError::Validation(format!("invalid {field} '{raw}'; expected YYYY-MM-DD")))
}

pub(crate) fn parse_opt_date(raw: Option<&str>, field: &str) -> MrpResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => parse_required_date(s, field).map(Some),
    }
}

pub(crate) fn parse_decimal_input(raw: &Value, field: &str) -> MrpResult<Decimal> {
    match raw {
        Value::String(s) => s
            .trim()
            .parse::<Decimal>()
            .map_err(|_| MrpError::Validation(format!("invalid decimal '{s}' for '{field}'"))),
        Value::Number(n) => n
            .to_string()
            .parse::<Decimal>()
            .map_err(|_| MrpError::Validation(format!("invalid number '{n}' for '{field}'"))),
        _ => Err(MrpError::Validation(format!(
            "invalid numeric value for '{field}'"
        ))),
    }
}

pub(crate) fn parse_opt_positive_decimal(
    raw: Option<&Value>,
    field: &str,
) -> MrpResult<Option<Decimal>> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if let Some(s) = val.as_str()
        && s.trim().is_empty()
    {
        return Ok(None);
    }
    let parsed = parse_decimal_input(val, field)?;
    if parsed <= Decimal::ZERO {
        return Err(MrpError::Validation(format!("{field} must be positive")));
    }
    Ok(Some(parsed))
}

fn sync_master_receipts_into_po(
    db: &TenantDb,
    po: &mut PurchaseOrder,
    master_rec: &PurchaseOrderRecord,
    actor_id: &str,
) -> MrpResult<()> {
    let mut sync_lines = Vec::new();
    for ml in &master_rec.lines {
        if ml.qty_received <= Decimal::ZERO {
            continue;
        }
        if let Some(pl) = po.lines.iter().find(|l| l.line_no == ml.line_no) {
            let delta = (ml.qty_received - pl.received_qty).min(pl.open_qty());
            if delta > Decimal::ZERO {
                sync_lines.push(GoodsReceiptLineInput {
                    po_line_no: pl.line_no,
                    quantity_received: delta,
                    lot_id: None,
                    storage_location: Some("MAIN".to_string()),
                });
            }
        }
    }
    if sync_lines.is_empty() {
        return Ok(());
    }
    let sync_actor = Actor::system_admin(actor_id);
    if po.status == PoStatus::Draft {
        po.approve(&sync_actor, db, "mrp-procure-sync")?;
    }
    let mut seq = po.receipts.len() + 1;
    let gr_id = loop {
        let cand = format!("GR-SYNC-{}-{seq:03}", po.id);
        if !po.receipts.iter().any(|r| r.gr_id == cand) {
            break cand;
        }
        seq += 1;
    };
    let _ = po.receive_goods(
        GoodsReceiptRequest {
            gr_id,
            receipt_date: Utc::now().date_naive(),
            delivery_note: Some("Synced prior receipt from master store".to_string()),
            fx_rate_to_functional: None,
            lines: sync_lines,
        },
        &sync_actor,
        db,
        "mrp-procure-sync",
    )?;
    Ok(())
}

pub(crate) fn ensure_po_in_event_store(
    db: &TenantDb,
    actor: &Actor,
    company: &CompanyCode,
    po_id: &str,
) -> MrpResult<(PurchaseOrder, Option<PurchaseOrderRecord>)> {
    let master_opt = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?.map(|s| s.data))
    })?;

    if let Ok(mut po) = PurchaseOrder::replay_from_store_for_company(db, company, po_id) {
        if let Some(ref master_rec) = master_opt {
            if po.status == PoStatus::Draft
                && !matches!(
                    master_rec.status,
                    PurchaseOrderStatus::Draft | PurchaseOrderStatus::Cancelled
                )
            {
                let sync_actor = Actor::system_admin(&actor.id);
                let _ = po.approve(&sync_actor, db, "mrp-procure-sync");
            }
            sync_master_receipts_into_po(db, &mut po, master_rec, &actor.id)?;
        }
        return Ok((po, master_opt));
    }

    let Some(rec) = master_opt.clone() else {
        return Err(MrpError::NotFound(format!(
            "purchase order '{po_id}' not found"
        )));
    };
    if &rec.company != company {
        return Err(MrpError::NotFound(format!(
            "purchase order '{po_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    Authorizer::check(actor, Permission::WriteDraft, company, Some(&rec.plant_id))?;

    let lines: Vec<PoLine> = rec
        .lines
        .iter()
        .map(|l| PoLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: if l.description.trim().is_empty() {
                l.item_id.as_str().to_string()
            } else {
                l.description.clone()
            },
            ordered_qty: l.qty_ordered,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            unit_price: l.unit_cost,
            weight_kg_per_unit: None,
            wbs_id: l.wbs_id.clone(),
            expected_delivery: l
                .vendor_confirmed_date
                .or(l.vendor_promise_date)
                .or(rec.vendor_confirmed_date)
                .or(rec.expected_date),
        })
        .collect();
    let sync_actor = Actor::system_admin(&actor.id);
    let mut po = PurchaseOrder::draft(
        &rec.id,
        rec.company.clone(),
        rec.plant_id.clone(),
        rec.vendor_id.clone(),
        rec.currency,
        rec.currency,
        Decimal::ONE,
        None,
        lines,
        &sync_actor,
        db,
        "mrp-procure",
    )?;
    if rec.status != PurchaseOrderStatus::Draft {
        let _ = po.approve(&sync_actor, db, "mrp-procure");
    }
    sync_master_receipts_into_po(db, &mut po, &rec, &actor.id)?;
    if rec.status == PurchaseOrderStatus::Cancelled
        && po.lines.iter().all(|l| l.received_qty.is_zero())
    {
        let _ = po.cancel(
            "Synced cancelled status from MasterStore",
            &sync_actor,
            db,
            "mrp-procure",
        );
    }
    Ok((po, master_opt))
}
