//! Purchase order lifecycle operations: create, line patch, issue, expedite,
//! reschedule, and cancel.

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    InMemoryEventStore, PartId, Permission, PlantId, Unit, VendorId, WbsId,
};
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, default_plant_for_company, enforce_write, enforce_write_any,
    parse_date_opt, parse_decimal_opt, resolve_company_code,
};
use bomcad_master::{
    ItemRecord, MasterStore, PirBreak, PoExpediteNoteRecord, PoLineRecord, PurchaseOrderRecord,
    PurchaseOrderStatus, VendorRecord,
};
use bomcad_ops::service::hydration::{check_item_mmsta_block_db, is_non_stock_po_line_category};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rusqlite::Connection;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::{PoLine, PoLineUpdate, PoStatus, PurchaseOrder, PurchaseOrderUpdate};

use super::{
    PERMS_PO_DRAFT_OR_EXPEDITE, ProcureCaller, ProcureOutcome, ProcureServiceError,
    ProcureServiceResult, default_unit_ea, ensure_po_in_event_store, lookup_po_scope_readonly,
    next_po_id_in_tx,
};

#[derive(Debug, Deserialize)]
pub struct CreatePoLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    #[serde(alias = "part_id")]
    pub item_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(alias = "unit_price")]
    pub unit_cost: FlexDec,
    #[serde(default = "default_unit_ea")]
    pub unit: String,
    #[serde(alias = "ordered_qty", alias = "qty")]
    pub qty_ordered: FlexDec,
    #[serde(default)]
    pub require_mtr_cert: bool,
    #[serde(default)]
    pub item_category: Option<String>,
    #[serde(default)]
    pub expense_account: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub vendor_promise_date: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
    #[serde(default)]
    pub required_date: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreatePoRequest {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "plant")]
    pub plant_id: Option<String>,
    pub vendor_id: String,
    #[serde(default)]
    pub order_date: Option<String>,
    #[serde(default)]
    pub expected_date: Option<String>,
    /// When the parts are needed; the expected delivery when omitted.
    #[serde(default)]
    pub required_date: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    /// Units of the company's currency one unit of the order's currency is worth; 1 when omitted.
    /// Receipts are valued at this rate.
    #[serde(default)]
    pub fx_rate_to_functional: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub is_subcontract: bool,
    #[serde(default)]
    pub parent_wo_id: Option<String>,
    pub lines: Vec<CreatePoLineInput>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PatchPoLineRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "unit_price")]
    pub unit_cost: Option<FlexDec>,
    #[serde(default, alias = "ordered_qty", alias = "qty")]
    pub qty_ordered: Option<FlexDec>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub expense_account: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct IssuePoRequest {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ExpeditePoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub required_date: Option<String>,
    #[serde(default, alias = "confirmed_date", alias = "expected_date")]
    pub vendor_confirmed_date: Option<String>,
    #[serde(default, alias = "status")]
    pub vendor_ack_status: Option<String>,
    #[serde(default)]
    pub carrier: Option<String>,
    #[serde(default, alias = "tracking_no")]
    pub tracking_number: Option<String>,
    #[serde(default, alias = "reason")]
    pub note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReschedulePoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub expected_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CancelPoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

pub(crate) struct ValidatedPoPlan {
    pub explicit_id: Option<String>,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub vendor_id: VendorId,
    pub po_currency: Currency,
    pub functional_currency: Currency,
    pub fx_rate: Decimal,
    pub order_date: chrono::NaiveDate,
    pub expected_date: Option<chrono::NaiveDate>,
    pub required_date: Option<chrono::NaiveDate>,
    pub is_draft: bool,
    pub is_subcontract: bool,
    pub parent_wo_id: Option<String>,
    pub po_lines: Vec<PoLine>,
    pub master_lines: Vec<PoLineRecord>,
}

pub(crate) fn validate_po_plan(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req: CreatePoRequest,
) -> ProcureServiceResult<ValidatedPoPlan> {
    let lc = caller.as_ledger_caller();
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
    let status_norm = req
        .status
        .as_deref()
        .map(str::trim)
        .unwrap_or("issued")
        .to_ascii_lowercase();
    let is_draft = status_norm == "draft";
    if is_draft {
        enforce_write_any(lc, &company, Some(&plant), PERMS_PO_DRAFT_OR_EXPEDITE)?;
    } else {
        enforce_write(lc, &company, Some(&plant), Permission::ApprovePo)?;
    }

    let vendor_trim = req.vendor_id.trim();
    if vendor_trim.is_empty() {
        return Err(ProcureServiceError::Validation(
            "vendor_id must not be empty".into(),
        ));
    }
    if req.lines.is_empty() {
        return Err(ProcureServiceError::Validation(
            "purchase order must contain at least one line".into(),
        ));
    }
    let vendor_id = VendorId::new(vendor_trim);
    let functional_currency = company_currency(db, &company)?;
    let vendor_currency = db.with_reader(|conn| {
        if let Some(s) = MasterStore::get::<VendorRecord>(conn, vendor_id.as_str())?
            && s.data.company == company
        {
            return Ok(Some(s.data.currency));
        }
        if let Some(s) =
            MasterStore::get_by_code::<VendorRecord>(conn, company.as_str(), vendor_id.as_str())?
        {
            return Ok(Some(s.data.currency));
        }
        Ok(None)
    })?;
    let po_currency = match req
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => Currency::new(code)?,
        None => vendor_currency.unwrap_or(functional_currency),
    };

    let order_date = parse_date_opt(req.order_date.as_deref(), "order_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let expected_date = parse_date_opt(req.expected_date.as_deref(), "expected_date")?;
    let required_date =
        parse_date_opt(req.required_date.as_deref(), "required_date")?.or(expected_date);
    let explicit_id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut po_lines = Vec::with_capacity(req.lines.len());
    let mut master_lines = Vec::with_capacity(req.lines.len());
    for (idx, line) in req.lines.iter().enumerate() {
        let item_trim = line.item_id.trim();
        let cat = line
            .item_category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "stock".to_string());
        let is_non_stock = is_non_stock_po_line_category(&cat);
        if !is_non_stock {
            if item_trim.is_empty() {
                return Err(ProcureServiceError::Validation(format!(
                    "stock PO line {} must specify an item_id",
                    idx + 1
                )));
            }
            check_item_mmsta_block_db(db, item_trim, plant.as_str(), "PO")?;
        }
        let qty_ordered = line.qty_ordered.parse("qty_ordered")?;
        if qty_ordered <= Decimal::ZERO {
            return Err(ProcureServiceError::Validation(format!(
                "PO line {} qty_ordered must be positive",
                idx + 1
            )));
        }
        let unit_cost = line.unit_cost.parse("unit_cost")?;
        if unit_cost < Decimal::ZERO {
            return Err(ProcureServiceError::Validation(format!(
                "PO line {} unit_cost cannot be negative",
                idx + 1
            )));
        }
        let unit = Unit::parse(&line.unit)?;
        let line_no = line.line_no.unwrap_or(((idx + 1) * 10) as u32);
        let promise_dt =
            parse_date_opt(line.vendor_promise_date.as_deref(), "vendor_promise_date")?;
        let req_dt = parse_date_opt(line.required_date.as_deref(), "required_date")?;
        let part_id = PartId::new(if item_trim.is_empty() {
            "NON-STOCK"
        } else {
            item_trim
        });
        let desc = line
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| part_id.as_str().to_string());
        let wbs_id = line
            .wbs_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(WbsId::new);

        po_lines.push(PoLine {
            line_no,
            part_id: part_id.clone(),
            description: desc.clone(),
            ordered_qty: qty_ordered,
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit,
            unit_price: unit_cost,
            weight_kg_per_unit: None,
            wbs_id: wbs_id.clone(),
            expected_delivery: promise_dt.or(expected_date),
        });
        master_lines.push(PoLineRecord {
            line_no,
            item_id: part_id,
            description: desc,
            unit_cost,
            unit,
            qty_ordered,
            qty_received: Decimal::ZERO,
            require_mtr_cert: line.require_mtr_cert,
            item_category: cat,
            expense_account: line
                .expense_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            cost_center: line
                .cost_center
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            vendor_promise_date: promise_dt.or(expected_date),
            work_order_id: line
                .work_order_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            wbs_id,
            required_date: req_dt,
            vendor_confirmed_date: None,
        });
    }

    let fx_rate = match parse_decimal_opt(
        req.fx_rate_to_functional.as_deref(),
        "fx_rate_to_functional",
    )? {
        Some(r) => r,
        None if po_currency == functional_currency => Decimal::ONE,
        None => {
            return Err(ProcureServiceError::Validation(format!(
                "fx_rate_to_functional is required when PO currency ({po_currency}) differs from company currency ({functional_currency})"
            )));
        }
    };
    Ok(ValidatedPoPlan {
        explicit_id,
        company,
        plant,
        vendor_id,
        po_currency,
        functional_currency,
        fx_rate,
        order_date,
        expected_date,
        required_date,
        is_draft,
        is_subcontract: req.is_subcontract,
        parent_wo_id: req
            .parent_wo_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        po_lines,
        master_lines,
    })
}

pub(crate) fn commit_po_plan_in_tx(
    tx: &rusqlite::Transaction<'_>,
    caller: ProcureCaller<'_>,
    plan: ValidatedPoPlan,
    extra_events: &[EventEnvelope],
) -> ErpResult<(PurchaseOrder, PurchaseOrderRecord)> {
    let po_id = match plan.explicit_id {
        Some(id) => id,
        None => next_po_id_in_tx(tx, &plan.company, plan.order_date)?,
    };
    let staging = InMemoryEventStore::new();
    let mut po = PurchaseOrder::draft(
        &po_id,
        plan.company.clone(),
        plan.plant.clone(),
        plan.vendor_id.clone(),
        plan.po_currency,
        plan.functional_currency,
        plan.fx_rate,
        None,
        plan.po_lines,
        caller.actor,
        &staging,
        "procure",
    )?;
    if !plan.is_draft {
        po.approve(caller.actor, &staging, "procure")?;
    }
    let mut events = staging.query(&EventFilter::default())?;
    events.extend(extra_events.iter().cloned());

    let master_po = PurchaseOrderRecord {
        id: po_id.clone(),
        company: plan.company,
        plant_id: plan.plant,
        vendor_id: plan.vendor_id,
        order_date: plan.order_date,
        expected_date: plan.expected_date,
        currency: plan.po_currency,
        is_subcontract: plan.is_subcontract,
        parent_wo_id: plan.parent_wo_id,
        status: if plan.is_draft {
            PurchaseOrderStatus::Draft
        } else {
            PurchaseOrderStatus::Issued
        },
        lines: plan.master_lines,
        required_date: plan.required_date,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };
    TenantDb::append_expected_in_tx(tx, &[("po", &po_id, 0u64)], &events)?;
    MasterStore::create(tx, &master_po)?;
    if !plan.is_draft {
        keep_supplier_prices(tx, &master_po)?;
    }
    Ok((po, master_po))
}

/// Creates a Purchase Order (Draft or Issued) atomically inside one SQLite write transaction,
/// enforcing plant material status blocks on stock lines, deriving currency from request,
/// vendor, or company, and syncing both `EventStore` and `MasterStore`.
pub fn create_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req: CreatePoRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let plan = validate_po_plan(db, caller, req)?;
    let company = plan.company.clone();
    let (po, master_po) = db.with_writer_tx(|tx| commit_po_plan_in_tx(tx, caller, plan, &[]))?;

    let event = json!({
        "kind": "po.created",
        "company": company.as_str(),
        "po_id": master_po.id,
        "status": master_po.status.as_str(),
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "purchase_order": po,
            "record": master_po,
        }),
        event,
    ))
}

/// Updates price, quantity, description, or account assignment fields on an open PO line,
/// syncing both `EventStore` and `MasterStore`.
pub fn patch_po_line(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    po_id: &str,
    line_no: u32,
    req: PatchPoLineRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, po_id))?
        .ok_or_else(|| ProcureServiceError::NotFound(format!("purchase order '{po_id}' not found")))?;
    if stored.data.company != company {
        return Err(ProcureServiceError::NotFound(format!(
            "purchase order '{po_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    if stored.data.status == PurchaseOrderStatus::Draft {
        enforce_write_any(
            lc,
            &company,
            Some(&stored.data.plant_id),
            PERMS_PO_DRAFT_OR_EXPEDITE,
        )?;
    } else {
        enforce_write(
            lc,
            &company,
            Some(&stored.data.plant_id),
            Permission::ApprovePo,
        )?;
    }

    if matches!(
        stored.data.status,
        PurchaseOrderStatus::Received | PurchaseOrderStatus::Closed | PurchaseOrderStatus::Cancelled
    ) {
        return Err(ProcureServiceError::Validation(format!(
            "Purchase order '{}' cannot be edited because its status is '{}'.",
            po_id,
            stored.data.status.as_str()
        )));
    }

    let existing_line = stored
        .data
        .lines
        .iter()
        .find(|l| l.line_no == line_no)
        .ok_or_else(|| {
            ProcureServiceError::NotFound(format!(
                "Line {line_no} not found on purchase order '{po_id}'"
            ))
        })?;

    let next_unit_cost = match &req.unit_cost {
        Some(v) => {
            let parsed = v.parse("unit_cost")?;
            if parsed < Decimal::ZERO {
                return Err(ProcureServiceError::Validation(
                    "unit_cost cannot be negative".into(),
                ));
            }
            if existing_line.qty_received > Decimal::ZERO && parsed != existing_line.unit_cost {
                return Err(ProcureServiceError::Validation(format!(
                    "PO '{}' line {} already has goods receipts ({} received); unit_cost cannot be changed retroactively.",
                    po_id, line_no, existing_line.qty_received
                )));
            }
            Some(parsed)
        }
        None => None,
    };
    let next_qty_ordered = match &req.qty_ordered {
        Some(v) => {
            let parsed = v.parse("qty_ordered")?;
            if parsed <= Decimal::ZERO {
                return Err(ProcureServiceError::Validation(
                    "qty_ordered must be positive".into(),
                ));
            }
            if parsed < existing_line.qty_received {
                return Err(ProcureServiceError::Validation(format!(
                    "qty_ordered ({parsed}) cannot be less than already received quantity ({}) on PO '{}' line {}.",
                    existing_line.qty_received, po_id, line_no
                )));
            }
            Some(parsed)
        }
        None => None,
    };
    let next_description = req
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    if next_unit_cost.is_none()
        && next_qty_ordered.is_none()
        && next_description.is_none()
        && req.cost_center.is_none()
        && req.expense_account.is_none()
        && req.work_order_id.is_none()
    {
        return Err(ProcureServiceError::Validation(
            "provide at least one line field to update (unit_cost, qty_ordered, description, cost_center, expense_account, or work_order_id)".into(),
        ));
    }

    let (mut po, _) = ensure_po_in_event_store(db, caller.actor, &company, po_id)?;
    if next_unit_cost.is_some() || next_qty_ordered.is_some() || next_description.is_some() {
        let reason = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("PO line updated before receipt")
            .to_string();
        po.update(
            PurchaseOrderUpdate {
                line_updates: vec![PoLineUpdate {
                    line_no,
                    ordered_qty: next_qty_ordered,
                    unit_price: next_unit_cost,
                    expected_delivery: None,
                    description: next_description.clone(),
                    wbs_id: None,
                }],
                add_lines: Vec::new(),
                remove_line_nos: Vec::new(),
                fx_rate_to_functional: None,
                reason,
            },
            caller.actor,
            db,
            "procure",
        )?;
    }

    let (updated_master, updated_line) = db.with_writer_tx(|tx| {
        let mut cur = MasterStore::get::<PurchaseOrderRecord>(tx, po_id)?
            .ok_or_else(|| ErpError::NotFound(format!("PO '{po_id}'")))?;
        let line = cur
            .data
            .lines
            .iter_mut()
            .find(|l| l.line_no == line_no)
            .ok_or_else(|| ErpError::NotFound(format!("PO '{po_id}' line {line_no}")))?;
        if let Some(uc) = next_unit_cost {
            line.unit_cost = uc;
        }
        if let Some(q) = next_qty_ordered {
            line.qty_ordered = q;
        }
        if let Some(ref desc) = next_description {
            line.description = desc.clone();
        }
        if let Some(ref cc) = req.cost_center {
            let t = cc.trim();
            line.cost_center = (!t.is_empty()).then(|| t.to_string());
        }
        if let Some(ref ea) = req.expense_account {
            let t = ea.trim();
            line.expense_account = (!t.is_empty()).then(|| t.to_string());
        }
        if let Some(ref wo) = req.work_order_id {
            let t = wo.trim();
            line.work_order_id = (!t.is_empty()).then(|| t.to_string());
        }
        let updated_line_clone = line.clone();
        MasterStore::update(tx, &cur.data, cur.version)?;
        Ok((cur.data, updated_line_clone))
    })?;

    let event = json!({
        "kind": "po.line_updated",
        "company": company.as_str(),
        "po_id": po_id,
        "line_no": line_no,
        "unit_cost": updated_line.unit_cost.to_string(),
        "qty_ordered": updated_line.qty_ordered.to_string(),
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "purchase_order": po,
            "record": updated_master,
            "line": updated_line,
        }),
        event,
    ))
}

/// Transitions a `Draft` Purchase Order to `Issued` (`Approved` in EventStore) so draft
/// purchase orders enter live MRP supply.
pub fn issue_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    po_id: &str,
    req: IssuePoRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(db, &company, po_id)?;
    enforce_write(lc, &scope_company, scope_plant.as_ref(), Permission::ApprovePo)?;

    let (mut po, master_opt) = ensure_po_in_event_store(db, caller.actor, &company, po_id)?;
    enforce_write(lc, &po.company, Some(&po.plant), Permission::ApprovePo)?;

    let master_is_draft = master_opt
        .as_ref()
        .map(|m| m.status == PurchaseOrderStatus::Draft)
        .unwrap_or(false);
    let event_is_draft = po.status == PoStatus::Draft;
    if !master_is_draft && !event_is_draft {
        let cur = master_opt
            .as_ref()
            .map(|m| m.status.as_str())
            .unwrap_or("issued");
        return Err(ProcureServiceError::Validation(format!(
            "Purchase order '{}' cannot be issued from status '{}' — only draft purchase orders can be issued.",
            po.id, cur
        )));
    }

    if let Some(ref mpo) = master_opt {
        for ml in &mpo.lines {
            if !is_non_stock_po_line_category(&ml.item_category) {
                check_item_mmsta_block_db(db, ml.item_id.as_str(), mpo.plant_id.as_str(), "PO")?;
            }
        }
    } else {
        for pl in &po.lines {
            check_item_mmsta_block_db(db, pl.part_id.as_str(), po.plant.as_str(), "PO")?;
        }
    }

    if event_is_draft {
        po.approve(caller.actor, db, "procure")?;
    }

    let updated_master = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
            stored.data.status = PurchaseOrderStatus::Issued;
            MasterStore::update(tx, &stored.data, stored.version)?;
            keep_supplier_prices(tx, &stored.data)?;
            return Ok(Some(stored.data));
        }
        Ok(None)
    })?;

    let event = json!({
        "kind": "po.issued",
        "company": company.as_str(),
        "po_id": po.id,
        "status": "issued",
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "purchase_order": po,
            "record": updated_master,
            "status": "issued",
        }),
        event,
    ))
}

/// An issued order is the supplier's price for each stock item it buys. The supplier becomes the
/// item's usual supplier at the plant when it has none, and the usual supplier's one-price record
/// follows its latest order. Quantity tiers someone set stay as they are.
fn keep_supplier_prices(tx: &Connection, po: &PurchaseOrderRecord) -> Result<(), ErpError> {
    for line in &po.lines {
        if is_non_stock_po_line_category(&line.item_category) || line.unit_cost <= Decimal::ZERO {
            continue;
        }
        let Some(stored) = MasterStore::get::<ItemRecord>(tx, line.item_id.as_str())? else {
            continue;
        };
        let mut item = stored.data.clone();
        if item.company != po.company || item.base_unit != line.unit {
            continue;
        }
        let settings = item.plant_mrp.entry(po.plant_id.as_str().to_string()).or_default();
        let usual = settings
            .preferred_vendor_id
            .get_or_insert_with(|| po.vendor_id.clone())
            .clone();
        let price = PirBreak {
            min_qty: Decimal::ONE,
            unit_price_6dp: line.unit_cost.round_dp(6),
            currency: po.currency,
            lead_time_days: settings.pir_price_breaks.first().and_then(|tier| tier.lead_time_days),
        };
        if usual == po.vendor_id && settings.pir_price_breaks.len() <= 1 {
            settings.pir_price_breaks = vec![price];
        }
        if item != stored.data {
            MasterStore::update(tx, &item, stored.version)?;
        }
    }
    Ok(())
}

fn is_confirmed_vendor_ack(status: Option<&str>) -> bool {
    matches!(status, Some("confirmed" | "expedited" | "in_transit"))
}

/// Records vendor confirmation/expedite dates, acknowledgment status, carrier/tracking
/// metadata, and appends a timestamped expedite note onto the purchase order.
pub fn expedite_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    po_id: &str,
    req: ExpeditePoRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(db, &company, po_id)?;
    enforce_write_any(
        lc,
        &scope_company,
        scope_plant.as_ref(),
        PERMS_PO_DRAFT_OR_EXPEDITE,
    )?;

    let (mut po, _) = ensure_po_in_event_store(db, caller.actor, &company, po_id)?;
    enforce_write_any(lc, &po.company, Some(&po.plant), PERMS_PO_DRAFT_OR_EXPEDITE)?;

    if matches!(po.status, PoStatus::Closed | PoStatus::Cancelled) {
        return Err(ProcureServiceError::Validation(format!(
            "Purchase order '{}' cannot be expedited because it is already closed or cancelled.",
            po.id
        )));
    }

    let required_dt = parse_date_opt(req.required_date.as_deref(), "required_date")?;
    let confirmed_dt =
        parse_date_opt(req.vendor_confirmed_date.as_deref(), "vendor_confirmed_date")?;
    let ack_status = match req
        .vendor_ack_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let norm = raw.to_ascii_lowercase();
            if !matches!(
                norm.as_str(),
                "unconfirmed"
                    | "confirmed"
                    | "expedited"
                    | "expedite_requested"
                    | "in_transit"
                    | "at_risk"
            ) {
                return Err(ProcureServiceError::Validation(format!(
                    "Invalid vendor acknowledgment status '{raw}'. Expected one of: unconfirmed, confirmed, expedited, expedite_requested, in_transit, at_risk."
                )));
            }
            Some(norm)
        }
        None => None,
    };

    let is_confirmed_ack = is_confirmed_vendor_ack(ack_status.as_deref());
    let effective_confirmed_dt = if is_confirmed_ack { confirmed_dt } else { None };

    if let Some(conf_dt) = effective_confirmed_dt
        && po.lines.iter().any(|l| l.open_qty() > Decimal::ZERO)
    {
        let resched_reason = req
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Vendor expedite confirmation")
            .to_string();
        po.reschedule_all_lines(conf_dt, resched_reason, caller.actor, db, "procure")?;
    }

    let author = if !caller.display_name.trim().is_empty() {
        caller.display_name.trim().to_string()
    } else {
        caller.actor.id.clone()
    };

    let (updated_master, created_note) = db.with_writer_tx(|tx| {
        let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? else {
            return Ok((None, None));
        };
        if let Some(req_dt) = required_dt {
            stored.data.required_date = Some(req_dt);
            for line in &mut stored.data.lines {
                if line.qty_ordered > line.qty_received {
                    line.required_date = Some(req_dt);
                }
            }
        }
        if let Some(conf_dt) = effective_confirmed_dt {
            stored.data.vendor_confirmed_date = Some(conf_dt);
            stored.data.expected_date = Some(conf_dt);
            for line in &mut stored.data.lines {
                if line.qty_ordered > line.qty_received {
                    line.vendor_promise_date = Some(conf_dt);
                    line.vendor_confirmed_date = Some(conf_dt);
                }
            }
        } else if ack_status.is_some() && !is_confirmed_ack {
            stored.data.vendor_confirmed_date = None;
            for line in &mut stored.data.lines {
                if line.qty_ordered > line.qty_received {
                    line.vendor_confirmed_date = None;
                }
            }
        }
        if let Some(ref ack) = ack_status {
            stored.data.vendor_ack_status = Some(ack.clone());
        }
        if let Some(ref c) = req.carrier {
            let trimmed = c.trim();
            stored.data.carrier = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }
        if let Some(ref t) = req.tracking_number {
            let trimmed = t.trim();
            stored.data.tracking_number = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }

        let note_text = req
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let mut parts = Vec::new();
                if let Some(ref st) = ack_status {
                    parts.push(format!("Status: {st}"));
                }
                if let Some(dt) = effective_confirmed_dt {
                    parts.push(format!("Vendor confirmed date: {dt}"));
                }
                if let Some(dt) = required_dt {
                    parts.push(format!("Required date: {dt}"));
                }
                if let Some(ref c) = stored.data.carrier {
                    parts.push(format!("Carrier: {c}"));
                }
                if let Some(ref t) = stored.data.tracking_number {
                    parts.push(format!("Tracking: {t}"));
                }
                if parts.is_empty() {
                    "Expedite update recorded".to_string()
                } else {
                    parts.join(" · ")
                }
            });
        let note_seq = stored.data.expedite_notes.len() + 1;
        let exp_note = PoExpediteNoteRecord {
            id: format!("EXP-{}-{note_seq:03}", stored.data.id),
            created_at: Utc::now().to_rfc3339(),
            author: author.clone(),
            note: note_text,
            confirmed_date: effective_confirmed_dt,
            status: ack_status.clone(),
        };
        stored.data.expedite_notes.push(exp_note.clone());
        MasterStore::update(tx, &stored.data, stored.version)?;
        Ok((Some(stored.data), Some(exp_note)))
    })?;

    let event = json!({
        "kind": "po.expedited",
        "company": company.as_str(),
        "po_id": po.id,
        "vendor_confirmed_date": effective_confirmed_dt.map(|d| d.to_string()),
        "vendor_ack_status": ack_status,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "purchase_order": po,
            "record": updated_master,
            "expedite_note": created_note,
        }),
        event,
    ))
}

/// Reschedules all open lines on a Purchase Order to a new expected delivery date.
pub fn reschedule_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    po_id: &str,
    req: ReschedulePoRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(db, &company, po_id)?;
    enforce_write_any(
        lc,
        &scope_company,
        scope_plant.as_ref(),
        PERMS_PO_DRAFT_OR_EXPEDITE,
    )?;

    let (mut po, _) = ensure_po_in_event_store(db, caller.actor, &company, po_id)?;
    enforce_write_any(lc, &po.company, Some(&po.plant), PERMS_PO_DRAFT_OR_EXPEDITE)?;

    let new_date = parse_date_opt(
        req.expected_date.as_deref().or(req.due_date.as_deref()),
        "expected_date",
    )?
    .ok_or_else(|| ProcureServiceError::Validation("expected_date or due_date is required".into()))?;
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Rescheduled via API")
        .to_string();

    let master_before = db.with_reader(|conn| {
        Ok(MasterStore::get::<PurchaseOrderRecord>(conn, &po.id)?.map(|s| s.data))
    })?;
    let current_expected = master_before
        .as_ref()
        .and_then(|m| {
            m.vendor_confirmed_date
                .or(m.expected_date)
                .or_else(|| {
                    m.lines
                        .iter()
                        .filter(|l| l.qty_ordered > l.qty_received)
                        .filter_map(|l| l.vendor_confirmed_date.or(l.vendor_promise_date))
                        .min()
                })
        })
        .or_else(|| {
            po.lines
                .iter()
                .filter(|l| l.open_qty() > Decimal::ZERO)
                .filter_map(|l| l.expected_delivery)
                .min()
        });
    let is_pull_in = current_expected.is_some_and(|cur| new_date < cur);

    if is_pull_in {
        if !matches!(
            po.status,
            PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
        ) {
            return Err(ProcureServiceError::Validation(format!(
                "Purchase order {} is {}. Its delivery dates can no longer change.",
                po.id, po.status
            )));
        }
        if !po.lines.iter().any(|l| l.open_qty() > Decimal::ZERO) {
            return Err(ProcureServiceError::Validation(format!(
                "PO '{}' has no open lines to reschedule",
                po.id
            )));
        }
        let ev = EventEnvelope::new(
            po.company.clone(),
            Some(po.plant.clone()),
            &caller.actor.id,
            "procure",
            "po",
            &po.id,
            "po.expedite_requested",
            json!({
                "po_id": po.id,
                "required_date": new_date.to_string(),
                "vendor_ack_status": "expedite_requested",
                "requested_by": caller.actor.id,
                "reason": &reason,
            }),
        );
        db.append(&[ev])?;
    } else {
        po.reschedule_all_lines(new_date, reason.clone(), caller.actor, db, "procure")?;
    }

    let author = if !caller.display_name.trim().is_empty() {
        caller.display_name.trim().to_string()
    } else {
        caller.actor.id.clone()
    };

    let updated_master = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
            if is_pull_in {
                stored.data.required_date = Some(new_date);
                stored.data.vendor_confirmed_date = None;
                stored.data.vendor_ack_status = Some("expedite_requested".to_string());
                for line in &mut stored.data.lines {
                    if line.qty_ordered > line.qty_received {
                        line.required_date = Some(new_date);
                        line.vendor_confirmed_date = None;
                    }
                }
                let note_seq = stored.data.expedite_notes.len() + 1;
                stored.data.expedite_notes.push(PoExpediteNoteRecord {
                    id: format!("EXP-{}-{note_seq:03}", stored.data.id),
                    created_at: Utc::now().to_rfc3339(),
                    author: author.clone(),
                    note: format!(
                        "Pull-in requested to {new_date} ({reason}) — awaiting supplier confirmation."
                    ),
                    confirmed_date: None,
                    status: Some("expedite_requested".to_string()),
                });
            } else {
                stored.data.expected_date = Some(new_date);
                stored.data.vendor_confirmed_date = None;
                stored.data.vendor_ack_status = Some("unconfirmed".to_string());
                for line in &mut stored.data.lines {
                    if line.qty_ordered > line.qty_received {
                        line.vendor_promise_date = Some(new_date);
                        line.vendor_confirmed_date = None;
                    }
                }
            }
            MasterStore::update(tx, &stored.data, stored.version)?;
            return Ok(Some(stored.data));
        }
        Ok(None)
    })?;

    let event = json!({
        "kind": "po.rescheduled",
        "company": company.as_str(),
        "po_id": po.id,
        "expected_date": if is_pull_in {
            current_expected.map(|d| d.to_string())
        } else {
            Some(new_date.to_string())
        },
        "required_date": is_pull_in.then(|| new_date.to_string()),
        "vendor_ack_status": if is_pull_in { "expedite_requested" } else { "unconfirmed" },
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({ "purchase_order": po, "record": updated_master }),
        event,
    ))
}

/// Cancels an open Purchase Order and mirrors the cancelled status to `MasterStore`.
pub fn cancel_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    po_id: &str,
    req: CancelPoRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (scope_company, scope_plant, _) = lookup_po_scope_readonly(db, &company, po_id)?;
    enforce_write(lc, &scope_company, scope_plant.as_ref(), Permission::ApprovePo)?;

    let (mut po, _) = ensure_po_in_event_store(db, caller.actor, &company, po_id)?;
    enforce_write(lc, &po.company, Some(&po.plant), Permission::ApprovePo)?;

    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancelled via API")
        .to_string();
    po.cancel(reason, caller.actor, db, "procure")?;

    let _ = db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<PurchaseOrderRecord>(tx, &po.id)? {
            stored.data.status = PurchaseOrderStatus::Cancelled;
            let _ = MasterStore::update(tx, &stored.data, stored.version);
        }
        Ok(())
    });

    let event = json!({
        "kind": "po.cancelled",
        "company": company.as_str(),
        "po_id": po.id,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({ "purchase_order": po }),
        event,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, CompanyCode};
    use bomcad_master::{BusinessProfile, CompanyRecord, Form1099Type, PlantRecord, PostalAddress};
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
    }

    #[test]
    fn reschedule_po_clears_vendor_confirmed_date_and_marks_unconfirmed() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Procure Test Co".into(),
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
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: co.clone(),
                    name: "Milwaukee".into(),
                    address: PostalAddress::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            MasterStore::create(
                tx,
                &VendorRecord {
                    id: VendorId::new("V-STEEL"),
                    company: co.clone(),
                    code: "V-STEEL".into(),
                    name: "Midwest Steel Supply".into(),
                    email: None,
                    phone: None,
                    address: None,
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    tax_id_tin: None,
                    legal_entity_type: None,
                    track_1099: false,
                    form_1099_type: Form1099Type::None,
                    default_expense_account: None,
                    is_subcontractor: false,
                    intercompany_partner: None,
                },
            )?;
            Ok(())
        })
        .expect("seed procurement master");

        create_po(
            &db,
            caller,
            CreatePoRequest {
                id: Some("PO-RESCHED-01".into()),
                company: Some("US01".into()),
                plant_id: Some("P100".into()),
                vendor_id: "V-STEEL".into(),
                order_date: Some("2026-06-01".into()),
                expected_date: Some("2026-06-12".into()),
                required_date: None,
                currency: Some("USD".into()),
                fx_rate_to_functional: None,
                status: Some("issued".into()),
                is_subcontract: false,
                parent_wo_id: None,
                lines: vec![CreatePoLineInput {
                    line_no: Some(10),
                    item_id: "BAR-4140".into(),
                    description: Some("4140 Alloy Steel Bar".into()),
                    unit_cost: FlexDec::Str("25.00".into()),
                    unit: "EA".into(),
                    qty_ordered: FlexDec::Int(40),
                    require_mtr_cert: false,
                    item_category: None,
                    expense_account: None,
                    cost_center: None,
                    vendor_promise_date: Some("2026-06-12".into()),
                    work_order_id: None,
                    wbs_id: None,
                    required_date: None,
                }],
            },
        )
        .expect("create issued PO");

        expedite_po(
            &db,
            caller,
            "PO-RESCHED-01",
            ExpeditePoRequest {
                company: Some("US01".into()),
                vendor_confirmed_date: Some("2026-06-15".into()),
                vendor_ack_status: Some("confirmed".into()),
                note: Some("Supplier confirmed June 15".into()),
                ..ExpeditePoRequest::default()
            },
        )
        .expect("record vendor confirmation");

        let before = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-RESCHED-01"))
            .expect("read PO before reschedule")
            .expect("PO exists")
            .data;
        assert_eq!(before.vendor_confirmed_date, Some(d(2026, 6, 15)));
        assert_eq!(before.vendor_ack_status.as_deref(), Some("confirmed"));
        assert_eq!(before.lines[0].vendor_confirmed_date, Some(d(2026, 6, 15)));

        reschedule_po(
            &db,
            caller,
            "PO-RESCHED-01",
            ReschedulePoRequest {
                company: Some("US01".into()),
                expected_date: Some("2026-06-22".into()),
                due_date: None,
                reason: Some("Align to updated production schedule".into()),
            },
        )
        .expect("reschedule PO");

        let after = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, "PO-RESCHED-01"))
            .expect("read PO after reschedule")
            .expect("PO exists")
            .data;
        assert_eq!(after.expected_date, Some(d(2026, 6, 22)));
        assert_eq!(after.vendor_confirmed_date, None);
        assert_eq!(after.vendor_ack_status.as_deref(), Some("unconfirmed"));
        assert_eq!(after.lines[0].vendor_promise_date, Some(d(2026, 6, 22)));
        assert_eq!(after.lines[0].vendor_confirmed_date, None);
    }

    fn seed_procure_master(db: &TenantDb, co: &CompanyCode) {
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Procure Test Co".into(),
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
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: co.clone(),
                    name: "Milwaukee".into(),
                    address: PostalAddress::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            MasterStore::create(
                tx,
                &VendorRecord {
                    id: VendorId::new("V-STEEL"),
                    company: co.clone(),
                    code: "V-STEEL".into(),
                    name: "Midwest Steel Supply".into(),
                    email: None,
                    phone: None,
                    address: None,
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    tax_id_tin: None,
                    legal_entity_type: None,
                    track_1099: false,
                    form_1099_type: Form1099Type::None,
                    default_expense_account: None,
                    is_subcontractor: false,
                    intercompany_partner: None,
                },
            )?;
            Ok(())
        })
        .expect("seed procurement master");
    }

    fn create_test_issued_po(db: &TenantDb, caller: ProcureCaller<'_>, po_id: &str, expected: &str) {
        create_po(
            db,
            caller,
            CreatePoRequest {
                id: Some(po_id.into()),
                company: Some("US01".into()),
                plant_id: Some("P100".into()),
                vendor_id: "V-STEEL".into(),
                order_date: Some("2026-06-01".into()),
                expected_date: Some(expected.into()),
                required_date: None,
                currency: Some("USD".into()),
                fx_rate_to_functional: None,
                status: Some("issued".into()),
                is_subcontract: false,
                parent_wo_id: None,
                lines: vec![CreatePoLineInput {
                    line_no: Some(10),
                    item_id: "BAR-4140".into(),
                    description: Some("4140 Alloy Steel Bar".into()),
                    unit_cost: FlexDec::Str("25.00".into()),
                    unit: "EA".into(),
                    qty_ordered: FlexDec::Int(40),
                    require_mtr_cert: false,
                    item_category: None,
                    expense_account: None,
                    cost_center: None,
                    vendor_promise_date: Some(expected.into()),
                    work_order_id: None,
                    wbs_id: None,
                    required_date: None,
                }],
            },
        )
        .expect("create issued PO");
    }

    #[test]
    fn an_issued_order_keeps_its_supplier_and_price_on_the_item() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };
        seed_procure_master(&db, &co);
        db.with_writer_tx(|tx| {
            let blank: ItemRecord = serde_json::from_value(json!({
                "id": "BLANK-6061", "company": "US01", "sku": "BLANK-6061", "name": "6061 blank",
                "kind": "purchased", "base_unit": "ea",
                "standard_unit_cost_6dp": "9.25", "default_sell_price": "0",
            }))
            .expect("item");
            MasterStore::create(tx, &blank)?;
            MasterStore::create(
                tx,
                &VendorRecord {
                    id: VendorId::new("V-MILLER"),
                    company: co.clone(),
                    code: "V-MILLER".into(),
                    name: "Miller Metals".into(),
                    email: None,
                    phone: None,
                    address: None,
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    tax_id_tin: None,
                    legal_entity_type: None,
                    track_1099: false,
                    form_1099_type: Form1099Type::None,
                    default_expense_account: None,
                    is_subcontractor: false,
                    intercompany_partner: None,
                },
            )?;
            Ok(())
        })
        .expect("seed blank and supplier");
        let buy = |id: &str, vendor: &str, price: &str, status: &str| {
            create_po(
                &db,
                caller,
                CreatePoRequest {
                    id: Some(id.into()),
                    company: Some("US01".into()),
                    plant_id: Some("P100".into()),
                    vendor_id: vendor.into(),
                    order_date: Some("2026-12-16".into()),
                    expected_date: None,
                    required_date: None,
                    currency: None,
                    fx_rate_to_functional: None,
                    status: Some(status.into()),
                    is_subcontract: false,
                    parent_wo_id: None,
                    lines: vec![CreatePoLineInput {
                        line_no: None,
                        item_id: "BLANK-6061".into(),
                        description: None,
                        unit_cost: FlexDec::Str(price.into()),
                        unit: "ea".into(),
                        qty_ordered: FlexDec::Int(4),
                        require_mtr_cert: false,
                        item_category: None,
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: None,
                        work_order_id: Some("WO-2026-0001".into()),
                        wbs_id: None,
                        required_date: None,
                    }],
                },
            )
            .expect("create PO");
        };
        let kept = || {
            let item = db
                .with_reader(|c| MasterStore::get::<ItemRecord>(c, "BLANK-6061"))
                .unwrap()
                .unwrap()
                .data;
            let settings = item.plant_mrp.get("P100").cloned().unwrap_or_default();
            let prices: Vec<String> = settings
                .pir_price_breaks
                .iter()
                .map(|tier| format!("{} from {}", tier.unit_price_6dp.normalize(), tier.min_qty))
                .collect();
            (settings.preferred_vendor_id.map(|v| v.as_str().to_string()), prices)
        };

        buy("PO-DRAFT", "V-STEEL", "8.00", "draft");
        assert_eq!(kept(), (None, vec![]));
        buy("PO-1", "V-MILLER", "9.25", "issued");
        assert_eq!(kept(), (Some("V-MILLER".into()), vec!["9.25 from 1".into()]));
        buy("PO-2", "V-MILLER", "9.75", "issued");
        assert_eq!(kept(), (Some("V-MILLER".into()), vec!["9.75 from 1".into()]));
        buy("PO-3", "V-STEEL", "8.50", "issued");
        issue_po(&db, caller, "PO-DRAFT", IssuePoRequest { company: Some("US01".into()) })
            .expect("issue the draft");
        assert_eq!(kept(), (Some("V-MILLER".into()), vec!["9.75 from 1".into()]));

        db.with_writer_tx(|tx| {
            let mut stored = MasterStore::get::<ItemRecord>(tx, "BLANK-6061")?.expect("item");
            let settings = stored.data.plant_mrp.get_mut("P100").expect("plant");
            settings.pir_price_breaks.push(PirBreak {
                min_qty: Decimal::from(50),
                unit_price_6dp: Decimal::new(850, 2),
                currency: Currency::USD,
                lead_time_days: None,
            });
            MasterStore::update(tx, &stored.data, stored.version)?;
            Ok(())
        })
        .expect("set a quantity tier");
        buy("PO-4", "V-MILLER", "9.10", "issued");
        assert_eq!(
            kept(),
            (Some("V-MILLER".into()), vec!["9.75 from 1".into(), "8.5 from 50".into()])
        );
    }

    /// A draft for 40 bars from V-STEEL at P100, expected June 8.
    fn draft_request(id: Option<&str>, needed: Option<&str>) -> CreatePoRequest {
        CreatePoRequest {
            id: id.map(Into::into),
            company: Some("US01".into()),
            plant_id: Some("P100".into()),
            vendor_id: "V-STEEL".into(),
            order_date: Some("2026-06-01".into()),
            expected_date: Some("2026-06-08".into()),
            required_date: needed.map(Into::into),
            currency: None,
            fx_rate_to_functional: None,
            status: Some("draft".into()),
            is_subcontract: false,
            parent_wo_id: None,
            lines: vec![CreatePoLineInput {
                line_no: None,
                item_id: "BAR-4140".into(),
                description: None,
                unit_cost: FlexDec::Str("25.00".into()),
                unit: "ea".into(),
                qty_ordered: FlexDec::Int(40),
                require_mtr_cert: false,
                item_category: None,
                expense_account: None,
                cost_center: None,
                vendor_promise_date: None,
                work_order_id: None,
                wbs_id: None,
                required_date: needed.map(Into::into),
            }],
        }
    }

    #[test]
    fn an_order_keeps_when_its_parts_are_needed_apart_from_their_expected_delivery() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };
        seed_procure_master(&db, &co);
        let order = |id: &str, needed: Option<&str>| {
            create_po(&db, caller, draft_request(Some(id), needed)).expect("create PO");
            db.with_reader(|c| MasterStore::get::<PurchaseOrderRecord>(c, id))
                .unwrap()
                .unwrap()
                .data
        };

        let needed = order("PO-NEEDED", Some("2026-06-15"));
        assert_eq!(needed.expected_date, Some(d(2026, 6, 8)));
        assert_eq!(needed.required_date, Some(d(2026, 6, 15)));
        assert_eq!(needed.lines[0].required_date, Some(d(2026, 6, 15)));
        assert_eq!(needed.lines[0].vendor_promise_date, Some(d(2026, 6, 8)));
        assert_eq!(order("PO-EXPECTED", None).required_date, Some(d(2026, 6, 8)));
    }

    #[test]
    fn an_order_takes_the_next_number_no_order_has() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };
        seed_procure_master(&db, &co);
        create_po(&db, caller, draft_request(Some("PO-2026-0001"), None)).expect("numbered by hand");
        let next = |db: &TenantDb| {
            create_po(db, caller, draft_request(None, None)).expect("numbered by the company").data
                ["record"]["id"]
                .clone()
        };
        assert_eq!(next(&db), json!("PO-2026-0002"));
        assert_eq!(next(&db), json!("PO-2026-0003"));
    }

    #[test]
    fn an_order_refuses_a_part_blocked_for_buying_and_leaves_issuing_to_buyers() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        seed_procure_master(&db, &co);
        db.with_writer_tx(|tx| {
            let blocked: ItemRecord = serde_json::from_value(json!({
                "id": "BOLT-M6", "company": "US01", "sku": "BOLT-M6", "name": "M6 hex bolt",
                "kind": "purchased", "base_unit": "ea", "standard_unit_cost_6dp": "0.25",
                "default_sell_price": "0.50", "material_status": "01 - Blocked for procurement",
            }))
            .expect("item");
            MasterStore::create(tx, &blocked)?;
            Ok(())
        })
        .expect("seed a blocked part");
        let buyer = Actor::system_admin("buyer-1");
        let planner = Actor {
            roles: vec![bomcad_erp_core::Role::Planner],
            ..Actor::system_admin("planner-1")
        };
        let buying = ProcureCaller {
            actor: &buyer,
            display_name: "Buyer One",
            is_agent: false,
        };
        let planning = ProcureCaller {
            actor: &planner,
            display_name: "Planner One",
            is_agent: false,
        };

        let mut bolts = draft_request(None, None);
        bolts.lines[0].item_id = "BOLT-M6".into();
        let refused = create_po(&db, buying, bolts);
        assert!(
            matches!(&refused, Err(ProcureServiceError::Validation(m)) if m.contains("blocked for purchasing")),
            "{refused:?}"
        );
        let issued = CreatePoRequest {
            status: Some("issued".into()),
            ..draft_request(None, None)
        };
        assert!(matches!(
            create_po(&db, planning, issued),
            Err(ProcureServiceError::Erp(ErpError::Unauthorized { .. }))
        ));
        create_po(&db, planning, draft_request(None, None)).expect("a planner's draft");
    }

    #[test]
    fn expedite_po_ignores_confirmed_date_unless_ack_is_confirmed_or_shipped() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };
        seed_procure_master(&db, &co);
        create_test_issued_po(&db, caller, "PO-EXP-GUARD", "2026-06-20");

        for unconfirmed_ack in [
            None,
            Some("unconfirmed".to_string()),
            Some("expedite_requested".to_string()),
            Some("at_risk".to_string()),
        ] {
            expedite_po(
                &db,
                caller,
                "PO-EXP-GUARD",
                ExpeditePoRequest {
                    company: Some("US01".into()),
                    required_date: Some("2026-06-10".into()),
                    vendor_confirmed_date: Some("2026-06-08".into()),
                    vendor_ack_status: unconfirmed_ack,
                    ..ExpeditePoRequest::default()
                },
            )
            .expect("unconfirmed expedite update");

            let master = db
                .with_reader(|c| MasterStore::get::<PurchaseOrderRecord>(c, "PO-EXP-GUARD"))
                .unwrap()
                .unwrap()
                .data;
            assert_eq!(master.expected_date, Some(d(2026, 6, 20)));
            assert_eq!(master.vendor_confirmed_date, None);
            assert_eq!(master.lines[0].vendor_promise_date, Some(d(2026, 6, 20)));
            assert_eq!(master.lines[0].vendor_confirmed_date, None);
            let ev_po = PurchaseOrder::replay_from_store_for_company(&db, &co, "PO-EXP-GUARD")
                .expect("replay PO");
            assert_eq!(ev_po.lines[0].expected_delivery, Some(d(2026, 6, 20)));
        }

        expedite_po(
            &db,
            caller,
            "PO-EXP-GUARD",
            ExpeditePoRequest {
                company: Some("US01".into()),
                vendor_confirmed_date: Some("2026-06-11".into()),
                vendor_ack_status: Some("expedited".into()),
                ..ExpeditePoRequest::default()
            },
        )
        .expect("confirmed expedite update");
        let confirmed = db
            .with_reader(|c| MasterStore::get::<PurchaseOrderRecord>(c, "PO-EXP-GUARD"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(confirmed.expected_date, Some(d(2026, 6, 11)));
        assert_eq!(confirmed.vendor_confirmed_date, Some(d(2026, 6, 11)));
        assert_eq!(confirmed.lines[0].vendor_confirmed_date, Some(d(2026, 6, 11)));
        let ev_po = PurchaseOrder::replay_from_store_for_company(&db, &co, "PO-EXP-GUARD")
            .expect("replay PO");
        assert_eq!(ev_po.lines[0].expected_delivery, Some(d(2026, 6, 11)));
    }

    #[test]
    fn reschedule_po_pull_in_sets_expedite_requested_without_advancing_expected_date() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };
        seed_procure_master(&db, &co);
        create_test_issued_po(&db, caller, "PO-PULLIN-01", "2026-06-20");

        expedite_po(
            &db,
            caller,
            "PO-PULLIN-01",
            ExpeditePoRequest {
                company: Some("US01".into()),
                vendor_confirmed_date: Some("2026-06-20".into()),
                vendor_ack_status: Some("confirmed".into()),
                ..ExpeditePoRequest::default()
            },
        )
        .expect("confirm original date");

        reschedule_po(
            &db,
            caller,
            "PO-PULLIN-01",
            ReschedulePoRequest {
                company: Some("US01".into()),
                expected_date: Some("2026-06-12".into()),
                due_date: None,
                reason: Some("Need bar stock earlier for rush WO".into()),
            },
        )
        .expect("pull-in reschedule");

        let pulled = db
            .with_reader(|c| MasterStore::get::<PurchaseOrderRecord>(c, "PO-PULLIN-01"))
            .unwrap()
            .unwrap()
            .data;
        assert_eq!(pulled.required_date, Some(d(2026, 6, 12)));
        assert_eq!(pulled.expected_date, Some(d(2026, 6, 20)));
        assert_eq!(pulled.vendor_confirmed_date, None);
        assert_eq!(pulled.vendor_ack_status.as_deref(), Some("expedite_requested"));
        assert_eq!(pulled.lines[0].required_date, Some(d(2026, 6, 12)));
        assert_eq!(pulled.lines[0].vendor_promise_date, Some(d(2026, 6, 20)));
        assert_eq!(pulled.lines[0].vendor_confirmed_date, None);

        let ev_po = PurchaseOrder::replay_from_store_for_company(&db, &co, "PO-PULLIN-01")
            .expect("replay PO");
        assert_eq!(ev_po.lines[0].expected_delivery, Some(d(2026, 6, 20)));
    }

    #[test]
    fn foreign_currency_po_requires_explicit_fx_rate_and_rejects_defaulting_to_one() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("buyer-1");
        let caller = ProcureCaller {
            actor: &actor,
            display_name: "Buyer One",
            is_agent: false,
        };
        seed_procure_master(&db, &co);

        let mut eur_no_fx = draft_request(None, None);
        eur_no_fx.id = Some("PO-EUR-NOFX".into());
        eur_no_fx.currency = Some("EUR".into());
        eur_no_fx.fx_rate_to_functional = None;
        let err = create_po(&db, caller, eur_no_fx)
            .expect_err("foreign currency PO without fx_rate_to_functional must fail closed");
        assert!(
            err.to_string().contains("fx_rate_to_functional is required"),
            "{err}"
        );

        let mut eur_with_fx = draft_request(None, None);
        eur_with_fx.id = Some("PO-EUR-OK".into());
        eur_with_fx.currency = Some("EUR".into());
        eur_with_fx.fx_rate_to_functional = Some("1.12".into());
        create_po(&db, caller, eur_with_fx).expect("foreign currency PO with explicit FX succeeds");
        let ev_po = PurchaseOrder::replay_from_store_for_company(&db, &co, "PO-EUR-OK")
            .expect("replay EUR PO");
        assert_eq!(ev_po.fx_rate_to_functional, Decimal::new(112, 2));
    }
}
