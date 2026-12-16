//! Tenant-scoped sales order fulfillment, quantity-break quoting, quote awarding,
//! quote PDF rendering, and Books estimate conversion workflows.

pub mod estimate_convert;
pub mod fulfillment;
pub mod margin;
pub mod pickup;
pub mod quotes;

use bomcad_erp_core::{Actor, CompanyBranding, CompanyCode, ErpError, EventStore, Permission, PlantId};
use bomcad_ledger::inventory_service::{LedgerCaller, LedgerServiceError};
use bomcad_master::{CompanyRecord, MasterStore, SalesOrderLineRecord, SalesOrderRecord};
use bomcad_ops::service::OpsServiceError;
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde_json::Value;
use thiserror::Error;

use crate::{SalesOrder, SalesOrderLine, workbench::WorkbenchError};

pub const PERMS_SHIP_SALES: &[Permission] = &[Permission::PostStock];
pub const PERMS_RESCHEDULE_SALES: &[Permission] = &[
    Permission::WriteSales,
    Permission::EditPlanningParams,
    Permission::ManageFinanceMaster,
    Permission::ManageMasterData,
];
pub const PERMS_WRITE_OR_CANCEL_SALES: &[Permission] = &[
    Permission::WriteSales,
    Permission::ManageFinanceMaster,
    Permission::ManageMasterData,
];
pub const PERMS_CREATE_QUOTE: &[Permission] = &[
    Permission::WriteSales,
    Permission::ConfigureQuote,
    Permission::ManageFinanceMaster,
    Permission::ManageMasterData,
];

/// Verified tenant caller context for sales order and quoting workflows.
#[derive(Clone, Copy)]
pub struct SalesOrdersCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

impl<'a> SalesOrdersCaller<'a> {
    pub fn as_ledger_caller(self) -> LedgerCaller<'a> {
        LedgerCaller {
            actor: self.actor,
            is_agent: self.is_agent,
        }
    }
}

/// Successful sales order workflow outcome paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct SalesOrdersOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl SalesOrdersOutcome {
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

/// Domain errors returned by sales order fulfillment, quoting, and estimate conversion.
#[derive(Debug, Error)]
pub enum SalesOrdersError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{message}")]
    Unprocessable {
        code: &'static str,
        message: String,
        details: Value,
    },
    #[error("{0}")]
    Internal(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

impl From<LedgerServiceError> for SalesOrdersError {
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

impl From<OpsServiceError> for SalesOrdersError {
    fn from(err: OpsServiceError) -> Self {
        match err {
            OpsServiceError::Validation(m) => Self::Validation(m),
            OpsServiceError::NotFound(m) => Self::NotFound(m),
            OpsServiceError::Forbidden(m) => Self::Forbidden(m),
            OpsServiceError::Conflict(m) => Self::Conflict(m),
            OpsServiceError::Unprocessable {
                code,
                message,
                details,
            } => Self::Unprocessable {
                code,
                message,
                details: details.unwrap_or(Value::Null),
            },
            OpsServiceError::Erp(e) => Self::Erp(e),
        }
    }
}

impl From<WorkbenchError> for SalesOrdersError {
    fn from(err: WorkbenchError) -> Self {
        match err {
            WorkbenchError::Validation(m) => Self::Validation(m),
            WorkbenchError::ValidationWithDetails { message, .. } => Self::Validation(message),
            WorkbenchError::NotFound(m) => Self::NotFound(m),
            WorkbenchError::Forbidden(m) => Self::Forbidden(m),
            WorkbenchError::Internal(m) => Self::Internal(m),
            WorkbenchError::Erp(e) => Self::Erp(e),
        }
    }
}

pub type SalesOrdersResult<T> = Result<T, SalesOrdersError>;

pub fn so_line_fulfillment_plant(line: &SalesOrderLineRecord, fallback_plant: &PlantId) -> PlantId {
    line.configuration_json
        .as_ref()
        .and_then(|v| v.get("fulfillment_plant_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .unwrap_or_else(|| fallback_plant.clone())
}

pub(crate) fn line_promise(
    order: &SalesOrderRecord,
    line: &SalesOrderLineRecord,
    previous: Option<&SalesOrderLine>,
) -> Option<chrono::NaiveDate> {
    if !line.is_configured_mto {
        return line.requested_date.or(order.requested_date);
    }
    previous
        .filter(|p| {
            p.part_id == line.item_id
                && p.ordered_qty == line.qty_ordered
                && p.source_plant == Some(so_line_fulfillment_plant(line, &order.plant_id))
        })
        .and_then(|p| p.promised_date)
}

pub fn effective_so_line_plant(
    master_so: Option<&SalesOrderRecord>,
    fallback_plant: &PlantId,
    line_no: u32,
) -> PlantId {
    master_so
        .and_then(|so| so.lines.iter().find(|l| l.line_no == line_no))
        .map(|line| so_line_fulfillment_plant(line, fallback_plant))
        .unwrap_or_else(|| fallback_plant.clone())
}

/// Read-only SO scope lookup performed before event-store sync so unauthorized callers
/// fail closed with `403 FORBIDDEN` without writing events.
pub fn lookup_so_scope_readonly(
    db: &TenantDb,
    company: &CompanyCode,
    so_id: &str,
) -> SalesOrdersResult<(CompanyCode, Option<PlantId>, Option<SalesOrderRecord>)> {
    let master_stored = db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))?;
    if let Some(stored) = master_stored {
        if stored.status.eq_ignore_ascii_case("archived") {
            return Err(SalesOrdersError::NotFound(format!(
                "sales order '{so_id}' is archived"
            )));
        }
        return Ok((
            stored.data.company.clone(),
            Some(stored.data.plant_id.clone()),
            Some(stored.data),
        ));
    }
    if let Ok(so) = SalesOrder::replay_from_store_for_company(db, company, so_id) {
        return Ok((so.company, Some(so.plant), None));
    }
    Ok((company.clone(), None, None))
}

/// Ensures a Sales Order exists in the EventStore, hydrating from MasterStore when needed.
pub fn ensure_so_in_event_store(
    db: &TenantDb,
    store: &dyn EventStore,
    actor: &Actor,
    company: &CompanyCode,
    so_id: &str,
) -> SalesOrdersResult<(SalesOrder, Option<SalesOrderRecord>)> {
    let master_stored = db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))?;
    if let Some(ref stored) = master_stored
        && stored.status.eq_ignore_ascii_case("archived")
    {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' is archived"
        )));
    }
    let master_opt = master_stored.map(|s| s.data);

    if let Ok(mut so) = SalesOrder::replay_from_store_for_company(store, company, so_id) {
        if let Some(ref rec) = master_opt
            && !rec.lines.is_empty()
            && !matches!(
                so.status,
                crate::SalesOrderStatus::Cancelled | crate::SalesOrderStatus::Closed
            )
        {
            let master_desc = |ml: &SalesOrderLineRecord| -> String {
                if ml.description.trim().is_empty() {
                    ml.item_id.as_str().to_string()
                } else {
                    ml.description.clone()
                }
            };
            let lines_differ = so.lines.len() != rec.lines.len()
                || rec.lines.iter().any(|ml| {
                    let Some(sl) = so.lines.iter().find(|sl| sl.line_no == ml.line_no) else {
                        return true;
                    };
                    let expected_desc = master_desc(ml);
                    let expected_plant = Some(so_line_fulfillment_plant(ml, &rec.plant_id));
                    let expected_promised = line_promise(rec, ml, Some(sl));
                    sl.part_id != ml.item_id
                        || sl.ordered_qty != ml.qty_ordered
                        || sl.description != expected_desc
                        || sl.net_unit_price != ml.unit_price
                        || sl.unit != ml.unit
                        || sl.source_plant != expected_plant
                        || sl.promised_date != expected_promised
                        || sl.wbs_id != ml.wbs_id
                        || sl.shipped_qty < ml.qty_shipped
                });
            if lines_differ {
                let synced_lines: Vec<SalesOrderLine> = rec
                    .lines
                    .iter()
                    .map(|ml| {
                        let existing = so.lines.iter().find(|sl| sl.line_no == ml.line_no);
                        let same_part = existing.is_some_and(|e| e.part_id == ml.item_id);
                        SalesOrderLine {
                            line_no: ml.line_no,
                            part_id: ml.item_id.clone(),
                            description: master_desc(ml),
                            ordered_qty: ml.qty_ordered,
                            allocated_qty: if same_part {
                                existing.map_or(Decimal::ZERO, |e| e.allocated_qty)
                            } else {
                                Decimal::ZERO
                            },
                            shipped_qty: existing
                                .map_or(ml.qty_shipped, |e| e.shipped_qty.max(ml.qty_shipped)),
                            invoiced_qty: existing.map_or(Decimal::ZERO, |e| e.invoiced_qty),
                            unit: ml.unit,
                            list_unit_price: ml.unit_price,
                            discount_pct: Decimal::ZERO,
                            net_unit_price: ml.unit_price,
                            line_total: (ml.qty_ordered * ml.unit_price).round_dp(2),
                            commodity_code: if same_part {
                                existing.and_then(|e| e.commodity_code.clone())
                            } else {
                                None
                            },
                            wbs_id: ml.wbs_id.clone(),
                            source_plant: Some(so_line_fulfillment_plant(ml, &rec.plant_id)),
                            fulfillment_path: if same_part {
                                existing.and_then(|e| e.fulfillment_path)
                            } else {
                                None
                            },
                            promised_date: line_promise(rec, ml, existing),
                        }
                    })
                    .collect();
                let synced_status = if so.status == crate::SalesOrderStatus::PartiallyShipped
                    && synced_lines.iter().all(|l| l.open_to_ship().is_zero())
                {
                    if synced_lines
                        .iter()
                        .all(|l| l.invoiced_qty >= l.ordered_qty)
                    {
                        Some(crate::SalesOrderStatus::Invoiced)
                    } else {
                        Some(crate::SalesOrderStatus::Shipped)
                    }
                } else {
                    None
                };
                so.sync_lines(
                    synced_lines,
                    synced_status,
                    &Actor::system_admin(&actor.id),
                    store,
                    "sales",
                )?;
            }
        }
        return Ok((so, master_opt));
    }

    let Some(rec) = master_opt.clone() else {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' not found"
        )));
    };
    if &rec.company != company {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    let so = create_order_from_master(&rec, &Actor::system_admin(&actor.id), store)?;
    Ok((so, master_opt))
}

fn create_order_from_master(
    rec: &SalesOrderRecord,
    actor: &Actor,
    store: &dyn EventStore,
) -> SalesOrdersResult<SalesOrder> {
    let lines: Vec<SalesOrderLine> = rec
        .lines
        .iter()
        .map(|l| SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: if l.description.trim().is_empty() {
                l.item_id.as_str().to_string()
            } else {
                l.description.clone()
            },
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: l.wbs_id.clone(),
            source_plant: Some(so_line_fulfillment_plant(l, &rec.plant_id)),
            fulfillment_path: None,
            promised_date: line_promise(rec, l, None),
        })
        .collect();
    let so = SalesOrder::create(
        &rec.id,
        rec.company.clone(),
        rec.plant_id.clone(),
        rec.customer_id.clone(),
        None,
        rec.customer_po.clone(),
        rec.currency,
        rec.currency,
        Decimal::ONE,
        rec.order_date,
        rec.requested_date.unwrap_or(rec.order_date),
        lines,
        None,
        actor,
        store,
        "sales",
    )?;
    Ok(so)
}

pub fn company_branding(db: &TenantDb, company: &CompanyCode) -> SalesOrdersResult<CompanyBranding> {
    let rec = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    Ok(match rec {
        Some(c) => CompanyBranding {
            legal_name: if c.legal_name.trim().is_empty() {
                c.company_code.as_str().to_string()
            } else {
                c.legal_name
            },
            street: c.street,
            city: c.city,
            state: c.state,
            postal_code: c.postal_code,
            country_iso2: if c.country_iso2.trim().is_empty() {
                "US".to_string()
            } else {
                c.country_iso2
            },
            phone: c.phone.unwrap_or_default(),
            email: c.email.unwrap_or_default(),
            website: c.website.unwrap_or_default(),
            tax_id: c.tax_id,
            remit_to_note: c.remit_to_note.unwrap_or_default(),
            logo_png_base64: c.logo_base64,
            show_barcode: c.show_barcode,
        },
        None => CompanyBranding::minimal(company.as_str()),
    })
}
