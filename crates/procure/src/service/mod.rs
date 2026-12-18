//! Tenant-scoped procurement, goods receipt, landed cost, non-stock requisition,
//! and one-time vendor service operations.

pub mod orders;
pub mod receipts;
pub mod requisitions;

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, ErpError, EventFilter, EventStore, Permission, PlantId,
};
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerServiceError, list_all_master};
use bomcad_master::{
    MasterStore, PostalAddress, PurchaseOrderRecord, PurchaseOrderStatus, PurchaseRequisitionRecord,
};
use bomcad_ops::service::OpsServiceError;
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::{GoodsReceiptLineInput, GoodsReceiptRequest, PoLine, PoStatus, PurchaseOrder};

pub const PERMS_APPROVE_PO: &[Permission] = &[Permission::ApprovePo];
pub const PERMS_POST_STOCK: &[Permission] = &[Permission::PostStock];
pub const PERMS_PO_DRAFT_OR_EXPEDITE: &[Permission] = &[
    Permission::ApprovePo,
    Permission::ManageProcurementMaster,
    Permission::EditPlanningParams,
];
pub const PERMS_NON_STOCK_PR: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::EditEngineeringMaster,
    Permission::ManageProcurementMaster,
    Permission::Admin,
];
pub const PERMS_OTV_REQUEST: &[Permission] = &[
    Permission::EditPlanningParams,
    Permission::EditEngineeringMaster,
    Permission::ManageProcurementMaster,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];
pub const PERMS_OTV_DECISION: &[Permission] = &[
    Permission::ManageProcurementMaster,
    Permission::ManageFinanceMaster,
    Permission::Admin,
];

/// Verified tenant caller context for procurement service operations.
#[derive(Clone, Copy)]
pub struct ProcureCaller<'a> {
    pub actor: &'a Actor,
    pub display_name: &'a str,
    pub is_agent: bool,
}

impl<'a> ProcureCaller<'a> {
    pub fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful procurement service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct ProcureOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl ProcureOutcome {
    pub fn ok(data: Value) -> Self {
        Self {
            data,
            notify_event: None,
        }
    }

    pub fn with_event(data: Value, event: Value) -> Self {
        Self {
            data,
            notify_event: Some(event),
        }
    }
}

/// Domain errors returned by procurement, receipt, landed cost, and requisition workflows.
#[derive(Debug, Error)]
pub enum ProcureServiceError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for ProcureServiceError {
    fn from(err: LedgerServiceError) -> Self {
        match err {
            LedgerServiceError::Validation(m) => Self::Validation(m),
            LedgerServiceError::NotFound(m) => Self::NotFound(m),
            LedgerServiceError::Forbidden(m) => Self::Forbidden(m),
            LedgerServiceError::Conflict(m) => Self::Conflict(m),
            LedgerServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<OpsServiceError> for ProcureServiceError {
    fn from(err: OpsServiceError) -> Self {
        match err {
            OpsServiceError::Validation(m) => Self::Validation(m),
            OpsServiceError::NotFound(m) => Self::NotFound(m),
            OpsServiceError::Forbidden(m) => Self::Forbidden(m),
            OpsServiceError::Conflict(m) => Self::Conflict(m),
            OpsServiceError::Unprocessable { message, .. } => Self::Validation(message),
            OpsServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type ProcureServiceResult<T> = Result<T, ProcureServiceError>;

/// Postal address accepted as either a structured object or free-form street text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FlexAddress {
    Structured(PostalAddress),
    Text(String),
}

impl FlexAddress {
    pub fn to_postal_address(&self) -> PostalAddress {
        match self {
            Self::Structured(p) => p.clone(),
            Self::Text(s) => PostalAddress {
                street: s.trim().to_string(),
                ..Default::default()
            },
        }
    }
}

/// Persisted event metadata for a non-stock purchase requisition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NonStockPrMeta {
    pub pr_id: String,
    pub company: String,
    pub plant_id: String,
    pub description: String,
    pub quantity: String,
    pub unit: String,
    pub estimated_unit_cost: String,
    pub estimated_total: String,
    pub needed_by_date: String,
    pub expense_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order_id: Option<String>,
    pub urgency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    pub requested_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_time_vendor_request_id: Option<String>,
    pub created_at: String,
}

/// Persisted projection of a one-time vendor approval request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OneTimeVendorRequestRecord {
    pub id: String,
    pub company: String,
    pub vendor_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(default = "default_payment_terms_30")]
    pub payment_terms_days: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<FlexAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_pr_id: Option<String>,
    pub status: String,
    pub requested_by: String,
    pub requested_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

fn default_payment_terms_30() -> u16 {
    30
}

pub(crate) fn default_sloc() -> String {
    "MAIN".to_string()
}

pub(crate) fn default_unit_ea() -> String {
    "EA".to_string()
}

/// The company's next purchase order number in the order date's year that no purchase order
/// of the tenant already has. Numbers are counted per company and kept tenant-wide.
pub(crate) fn next_po_id(
    db: &TenantDb,
    company: &CompanyCode,
    order_date: NaiveDate,
) -> ProcureServiceResult<String> {
    loop {
        let seq = db.next_sequence(&format!("PO-{}", company.as_str()))?;
        let id = format!("PO-{}-{seq:04}", order_date.format("%Y"));
        let taken = db.with_reader(|conn| {
            Ok(MasterStore::get::<PurchaseOrderRecord>(conn, &id)?.is_some())
        })?;
        if !taken {
            return Ok(id);
        }
    }
}

/// Read-only PO scope lookup performed before event-store sync so unauthorized callers
/// fail closed with `403 FORBIDDEN` without writing events.
pub fn lookup_po_scope_readonly(
    db: &TenantDb,
    company: &CompanyCode,
    po_id: &str,
) -> ProcureServiceResult<(CompanyCode, Option<PlantId>, Option<PurchaseOrderRecord>)> {
    let master_opt = db.with_reader(|conn| {
        Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?.map(|s| s.data))
    })?;
    if let Some(ref m) = master_opt {
        return Ok((m.company.clone(), Some(m.plant_id.clone()), master_opt));
    }
    if let Ok(po) = PurchaseOrder::replay_from_store_for_company(db, company, po_id) {
        return Ok((po.company, Some(po.plant), None));
    }
    Ok((company.clone(), None, None))
}

fn sync_master_receipts_into_po(
    db: &TenantDb,
    po: &mut PurchaseOrder,
    master_rec: &PurchaseOrderRecord,
    actor_id: &str,
) -> ProcureServiceResult<()> {
    if matches!(
        po.status,
        PoStatus::Cancelled | PoStatus::Closed | PoStatus::Received | PoStatus::Invoiced
    ) {
        return Ok(());
    }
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
        po.approve(&sync_actor, db, "procure-sync")?;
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
            delivery_note: Some("Synced prior receipt from MasterStore".to_string()),
            fx_rate_to_functional: None,
            lines: sync_lines,
        },
        &sync_actor,
        db,
        "procure-sync",
    )?;
    Ok(())
}

/// Ensures a Purchase Order exists in the EventStore (hydrating from MasterStore when needed)
/// and reconciles any prior master-level receipts onto the event-sourced aggregate.
pub fn ensure_po_in_event_store(
    db: &TenantDb,
    actor: &Actor,
    company: &CompanyCode,
    po_id: &str,
) -> ProcureServiceResult<(PurchaseOrder, Option<PurchaseOrderRecord>)> {
    let master_opt = db.with_reader(|conn| {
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
                let _ = po.approve(&sync_actor, db, "procure-sync");
            }
            sync_master_receipts_into_po(db, &mut po, master_rec, &actor.id)?;
        }
        return Ok((po, master_opt));
    }

    let Some(rec) = master_opt.clone() else {
        return Err(ProcureServiceError::NotFound(format!(
            "purchase order '{po_id}' not found"
        )));
    };
    if &rec.company != company {
        return Err(ProcureServiceError::NotFound(format!(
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
        "procure",
    )?;
    if rec.status != PurchaseOrderStatus::Draft {
        let _ = po.approve(&sync_actor, db, "procure");
    }
    sync_master_receipts_into_po(db, &mut po, &rec, &actor.id)?;
    if rec.status == PurchaseOrderStatus::Cancelled
        && po.lines.iter().all(|l| l.received_qty.is_zero())
    {
        let _ = po.cancel(
            "Synced cancelled status from MasterStore",
            &sync_actor,
            db,
            "procure-sync",
        );
    }
    Ok((po, master_opt))
}

pub fn load_non_stock_pr_meta_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> ProcureServiceResult<BTreeMap<String, NonStockPrMeta>> {
    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("procure_non_stock_pr".to_string()),
        event_type: Some("procure.non_stock_pr_created".to_string()),
        ..Default::default()
    })?;
    events.sort_by(|a, b| {
        a.seq
            .unwrap_or(u64::MAX)
            .cmp(&b.seq.unwrap_or(u64::MAX))
            .then(a.occurred_at.cmp(&b.occurred_at))
            .then(a.id.cmp(&b.id))
    });
    let mut out = BTreeMap::new();
    for ev in events {
        if let Ok(meta) = serde_json::from_value::<NonStockPrMeta>(ev.payload) {
            out.insert(meta.pr_id.clone(), meta);
        }
    }
    Ok(out)
}

pub fn load_one_time_vendor_requests(
    db: &TenantDb,
    company: &CompanyCode,
) -> ProcureServiceResult<BTreeMap<String, OneTimeVendorRequestRecord>> {
    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("one_time_vendor_request".to_string()),
        ..Default::default()
    })?;
    events.sort_by(|a, b| {
        a.seq
            .unwrap_or(u64::MAX)
            .cmp(&b.seq.unwrap_or(u64::MAX))
            .then(a.occurred_at.cmp(&b.occurred_at))
            .then(a.id.cmp(&b.id))
    });
    let mut out: BTreeMap<String, OneTimeVendorRequestRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            "vendor.one_time_requested" => {
                if let Ok(rec) = serde_json::from_value::<OneTimeVendorRequestRecord>(ev.payload) {
                    out.insert(rec.id.clone(), rec);
                }
            }
            "vendor.one_time_approved" => {
                if let Some(rec) = out.get_mut(&ev.aggregate_id) {
                    rec.status = "approved".to_string();
                    rec.approved_by = ev
                        .payload
                        .get("approved_by")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.actor_id.clone()));
                    rec.approved_at = ev
                        .payload
                        .get("approved_at")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.occurred_at.to_rfc3339()));
                    rec.approved_vendor_id = ev
                        .payload
                        .get("approved_vendor_id")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                }
            }
            "vendor.one_time_rejected" => {
                if let Some(rec) = out.get_mut(&ev.aggregate_id) {
                    rec.status = "rejected".to_string();
                    rec.rejected_by = ev
                        .payload
                        .get("rejected_by")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.actor_id.clone()));
                    rec.rejected_at = ev
                        .payload
                        .get("rejected_at")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ev.occurred_at.to_rfc3339()));
                    rec.rejection_reason = ev
                        .payload
                        .get("reason")
                        .or_else(|| ev.payload.get("rejection_reason"))
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

pub fn find_otv_for_pr<'a>(
    otv_map: &'a BTreeMap<String, OneTimeVendorRequestRecord>,
    pr_id: &str,
    meta: Option<&NonStockPrMeta>,
) -> Option<&'a OneTimeVendorRequestRecord> {
    if let Some(otv_id) = meta.and_then(|m| m.one_time_vendor_request_id.as_deref())
        && let Some(rec) = otv_map.get(otv_id)
    {
        return Some(rec);
    }
    otv_map
        .values()
        .find(|r| r.linked_pr_id.as_deref() == Some(pr_id))
}

pub fn find_pending_otv_for_pr<'a>(
    otv_map: &'a BTreeMap<String, OneTimeVendorRequestRecord>,
    pr_id: &str,
    meta: Option<&NonStockPrMeta>,
) -> Option<&'a OneTimeVendorRequestRecord> {
    if let Some(otv_id) = meta.and_then(|m| m.one_time_vendor_request_id.as_deref())
        && let Some(rec) = otv_map.get(otv_id)
        && rec.status == "pending"
    {
        return Some(rec);
    }
    otv_map
        .values()
        .find(|r| r.status == "pending" && r.linked_pr_id.as_deref() == Some(pr_id))
}

pub fn resolve_pr_id_for_po_line(
    db: &TenantDb,
    company: &CompanyCode,
    po_id: &str,
    line_no: u32,
) -> ProcureServiceResult<Option<String>> {
    let conv_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("procure_non_stock_pr".to_string()),
        event_type: Some("procure.non_stock_pr_converted".to_string()),
        ..Default::default()
    })?;
    for ev in &conv_events {
        let ev_po = ev.payload.get("po_id").and_then(|v| v.as_str());
        let ev_line = ev.payload.get("line_no").and_then(|v| v.as_u64());
        if ev_po == Some(po_id) && ev_line == Some(u64::from(line_no)) {
            if let Some(pr_id) = ev.payload.get("pr_id").and_then(|v| v.as_str()) {
                return Ok(Some(pr_id.to_string()));
            }
            return Ok(Some(ev.aggregate_id.clone()));
        }
    }
    let prs = list_all_master::<PurchaseRequisitionRecord>(db, company)?;
    let matching: Vec<&PurchaseRequisitionRecord> = prs
        .iter()
        .filter(|pr| pr.converted_po_id.as_deref() == Some(po_id))
        .collect();
    if matching.len() == 1 {
        return Ok(Some(matching[0].id.clone()));
    }
    if line_no >= 10 && line_no.is_multiple_of(10) {
        let idx = ((line_no / 10) - 1) as usize;
        if let Some(pr) = matching.get(idx) {
            return Ok(Some(pr.id.clone()));
        }
    }
    Ok(None)
}
