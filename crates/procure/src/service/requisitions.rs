//! Purchase requisition conversion, non-stock requisitions, one-time vendor
//! request approval workflows, unified buyer queue, and non-stock audit trace.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    AccountCode, Currency, ErpError, EventEnvelope, EventFilter, EventStore, JournalEntry, PartId,
    Permission, PlantId, Unit, VendorId,
};
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, default_plant_for_company, enforce_read, enforce_write,
    enforce_write_any, list_all_master, parse_date_opt, resolve_company_code, trim_non_empty,
};
use bomcad_master::{
    Form1099Type, ItemRecord, MasterStore, PurchaseOrderRecord, PurchaseOrderStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, VendorRecord, WorkOrderRecord,
};
use bomcad_ops::service::hydration::is_non_stock_po_line_category;
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use super::orders::{
    CreatePoLineInput, CreatePoRequest, commit_po_plan_in_tx, validate_po_plan,
};
use super::{
    FlexAddress, NonStockPrMeta, OneTimeVendorRequestRecord, PERMS_NON_STOCK_PR,
    PERMS_OTV_DECISION, PERMS_OTV_REQUEST, ProcureCaller, ProcureOutcome, ProcureServiceError,
    ProcureServiceResult, find_otv_for_pr, find_pending_otv_for_pr, load_non_stock_pr_meta_map,
    load_one_time_vendor_requests, next_po_id_in_tx,
};

#[derive(Debug, Default, Deserialize)]
pub struct ConvertRequisitionsRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub requisition_ids: Vec<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub order_date: Option<String>,
    #[serde(default)]
    pub expected_date: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub fx_rate_to_functional: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct InlineOneTimeVendorInput {
    #[serde(alias = "vendor_name")]
    pub name: String,
    #[serde(default)]
    pub contact_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub tax_id: Option<String>,
    #[serde(default)]
    pub payment_terms_days: Option<u16>,
    #[serde(default)]
    pub address: Option<FlexAddress>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateNonStockPrRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "plant")]
    pub plant_id: Option<String>,
    pub description: String,
    #[serde(alias = "qty")]
    pub quantity: FlexDec,
    #[serde(default)]
    pub unit: Option<String>,
    pub estimated_unit_cost: FlexDec,
    #[serde(alias = "needed_date")]
    pub needed_by_date: String,
    pub expense_account: String,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub urgency: Option<String>,
    #[serde(default)]
    pub justification: Option<String>,
    #[serde(default)]
    pub preferred_vendor_id: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub one_time_vendor: Option<InlineOneTimeVendorInput>,
}

#[derive(Debug, Default, Deserialize)]
pub struct OneTimeVendorListQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateOneTimeVendorRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "name")]
    pub vendor_name: String,
    #[serde(default)]
    pub contact_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub tax_id: Option<String>,
    #[serde(default)]
    pub payment_terms_days: Option<u16>,
    #[serde(default)]
    pub address: Option<FlexAddress>,
    #[serde(default)]
    pub justification: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub linked_pr_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ApproveOneTimeVendorRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub vendor_code: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub payment_terms_days: Option<u16>,
    #[serde(default)]
    pub default_expense_account: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RejectOneTimeVendorRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct BuyerQueueQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct NonStockTraceQuery {
    #[serde(default)]
    pub company: Option<String>,
}

/// Converts one or more open purchase requisitions into an issued Purchase Order,
/// enforcing plant material blocks and pending one-time vendor approval gates.
pub fn convert_requisitions_to_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req: ConvertRequisitionsRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let default_company = resolve_company_code(db, caller.actor, None)?;
    enforce_write(lc, &default_company, None, Permission::ApprovePo)?;

    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    if req.requisition_ids.is_empty() {
        return Err(ProcureServiceError::Validation(
            "requisition_ids must contain at least one requisition".into(),
        ));
    }

    let mut seen_ids = BTreeSet::new();
    let mut req_records = Vec::new();
    for rid in &req.requisition_ids {
        let trimmed = rid.trim();
        if trimmed.is_empty() {
            return Err(ProcureServiceError::Validation(
                "requisition_ids must not contain empty IDs".into(),
            ));
        }
        if !seen_ids.insert(trimmed.to_string()) {
            return Err(ProcureServiceError::Validation(format!(
                "duplicate requisition id '{trimmed}' in conversion batch"
            )));
        }
        let stored = db
            .with_reader(|conn| MasterStore::get::<PurchaseRequisitionRecord>(conn, trimmed))?
            .ok_or_else(|| ProcureServiceError::NotFound(format!("requisition '{rid}' not found")))?;
        if stored.data.company != company {
            return Err(ProcureServiceError::NotFound(format!(
                "requisition '{rid}' not found in company '{}'",
                company.as_str()
            )));
        }
        if matches!(
            stored.data.status,
            PurchaseRequisitionStatus::Converted | PurchaseRequisitionStatus::Cancelled
        ) {
            return Err(ProcureServiceError::Conflict(format!(
                "requisition '{rid}' is already {:?}",
                stored.data.status
            )));
        }
        req_records.push(stored);
    }

    let mut distinct_plants: BTreeSet<String> = BTreeSet::new();
    for stored in &req_records {
        enforce_write(
            lc,
            &company,
            Some(&stored.data.plant_id),
            Permission::ApprovePo,
        )?;
        distinct_plants.insert(stored.data.plant_id.as_str().to_string());
    }
    if distinct_plants.len() > 1 {
        let list: Vec<&str> = distinct_plants.iter().map(String::as_str).collect();
        return Err(ProcureServiceError::Validation(format!(
            "Cannot combine requisitions from multiple plants ({}) into a single purchase order.",
            list.join(", ")
        )));
    }
    let plant = req_records[0].data.plant_id.clone();

    let otv_map = load_one_time_vendor_requests(db, &company)?;
    let ns_meta_map = load_non_stock_pr_meta_map(db, &company)?;
    for stored in &req_records {
        let pr = &stored.data;
        if let Some(pending_otv) =
            find_pending_otv_for_pr(&otv_map, &pr.id, ns_meta_map.get(&pr.id))
        {
            return Err(ProcureServiceError::Validation(format!(
                "Requisition '{}' cannot be converted to a purchase order while one-time vendor request '{}' ({}) is still pending approval.",
                pr.id, pending_otv.id, pending_otv.vendor_name
            )));
        }
    }

    let vendor_id = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new)
        .or_else(|| {
            req_records
                .iter()
                .find_map(|r| r.data.preferred_vendor_id.clone())
        })
        .ok_or_else(|| {
            ProcureServiceError::Validation(
                "vendor_id is required when requisitions have no preferred_vendor_id".into(),
            )
        })?;

    let order_date = parse_date_opt(req.order_date.as_deref(), "order_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let expected_date = parse_date_opt(req.expected_date.as_deref(), "expected_date")?
        .or_else(|| req_records.iter().map(|r| r.data.needed_date).min())
        .unwrap_or(order_date + chrono::Duration::days(14));

    let functional_currency = company_currency(db, &company)?;
    let req_or_pr_currency_str = req
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            req_records.iter().find_map(|r| {
                r.data
                    .currency
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        });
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
    let currency = match req_or_pr_currency_str {
        Some(code) => Currency::new(code)?,
        None => vendor_currency.unwrap_or(functional_currency),
    };

    let mut lines = Vec::with_capacity(req_records.len());
    let mut non_stock = Vec::new();
    for (idx, stored) in req_records.iter().enumerate() {
        let pr = &stored.data;
        let ns_meta = ns_meta_map.get(&pr.id);
        let item_opt = db.with_reader(|conn| {
            Ok(MasterStore::get::<ItemRecord>(conn, pr.item_id.as_str())?.map(|s| s.data))
        })?;
        let is_non_stock = is_non_stock_po_line_category(&pr.item_category) || ns_meta.is_some();
        let unit_cost = pr
            .estimated_unit_cost
            .filter(|c| *c >= Decimal::ZERO)
            .or_else(|| {
                if !is_non_stock {
                    item_opt.as_ref().map(|i| i.standard_unit_cost_6dp)
                } else {
                    item_opt
                        .as_ref()
                        .map(|i| i.standard_unit_cost_6dp)
                        .filter(|c| *c > Decimal::ZERO)
                }
            })
            .unwrap_or(Decimal::ZERO);
        let require_mtr_cert = item_opt
            .as_ref()
            .and_then(|i| i.plant_mrp.get(pr.plant_id.as_str()))
            .is_some_and(|s| s.require_mtr_cert);
        let desc = pr
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| ns_meta.map(|m| m.description.clone()))
            .or_else(|| item_opt.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| pr.item_id.as_str().to_string());
        let item_category = if is_non_stock && pr.item_category.trim().is_empty() {
            "non_stock".to_string()
        } else if pr.item_category.trim().is_empty() {
            "stock".to_string()
        } else {
            pr.item_category.trim().to_ascii_lowercase()
        };
        let expense_account = pr
            .expense_account
            .clone()
            .or_else(|| ns_meta.map(|m| m.expense_account.clone()));
        let cost_center = pr
            .cost_center
            .clone()
            .or_else(|| ns_meta.and_then(|m| m.cost_center.clone()));
        let work_order_id = pr
            .work_order_id
            .clone()
            .or_else(|| ns_meta.and_then(|m| m.work_order_id.clone()));
        let line_no = ((idx + 1) * 10) as u32;
        if is_non_stock {
            non_stock.push(json!({
                "pr_id": pr.id,
                "line_no": line_no,
                "vendor_id": vendor_id.as_str(),
                "item_category": item_category,
                "expense_account": expense_account,
                "cost_center": cost_center,
                "work_order_id": work_order_id,
                "converted_by": caller.actor.id,
            }));
        }
        lines.push(CreatePoLineInput {
            line_no: Some(line_no),
            item_id: pr.item_id.as_str().to_string(),
            description: Some(desc),
            unit_cost: FlexDec::Str(unit_cost.to_string()),
            unit: pr.unit.code().to_string(),
            qty_ordered: FlexDec::Str(pr.qty.to_string()),
            require_mtr_cert,
            item_category: Some(item_category),
            expense_account,
            cost_center,
            vendor_promise_date: Some(expected_date.to_string()),
            work_order_id,
            wbs_id: None,
            required_date: Some(pr.needed_date.to_string()),
        });
    }

    let po_plan = validate_po_plan(
        db,
        caller,
        CreatePoRequest {
            id: None,
            company: Some(company.as_str().to_string()),
            plant_id: Some(plant.as_str().to_string()),
            vendor_id: vendor_id.as_str().to_string(),
            order_date: Some(order_date.to_string()),
            expected_date: Some(expected_date.to_string()),
            required_date: req_records.iter().map(|r| r.data.needed_date).min().map(|d| d.to_string()),
            currency: Some(currency.as_str().to_string()),
            fx_rate_to_functional: req.fx_rate_to_functional.clone(),
            status: Some("issued".into()),
            is_subcontract: false,
            parent_wo_id: None,
            lines,
        },
    )?;

    // Allocate PO ID, stage & append PO + PR events, insert master PO, and version-check/convert
    // every requisition inside ONE atomic SQLite write transaction.
    let (po, master_po) = db.with_writer_tx(|tx| {
        let po_id = next_po_id_in_tx(tx, &company, order_date)?;

        // Re-verify and update requisitions first inside the write lock so any concurrent buyer
        // conversion or version drift aborts before any PO event or master row is written.
        for stored in &req_records {
            let live = MasterStore::get::<PurchaseRequisitionRecord>(tx, &stored.data.id)?
                .ok_or_else(|| {
                    ErpError::NotFound(format!("requisition '{}' not found", stored.data.id))
                })?;
            if matches!(
                live.data.status,
                PurchaseRequisitionStatus::Converted | PurchaseRequisitionStatus::Cancelled
            ) {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("purchase_requisition:{}", stored.data.id),
                    expected: stored.version,
                    actual: live.version,
                });
            }
            let mut updated_pr = live.data;
            updated_pr.status = PurchaseRequisitionStatus::Converted;
            updated_pr.converted_po_id = Some(po_id.clone());
            MasterStore::update(tx, &updated_pr, stored.version)?;
        }

        let pr_conversion_events: Vec<EventEnvelope> = non_stock
            .iter()
            .map(|payload| {
                let mut p = payload.clone();
                p["po_id"] = json!(po_id);
                let pr_id = p["pr_id"].as_str().unwrap_or_default().to_string();
                EventEnvelope::new(
                    company.clone(),
                    Some(plant.clone()),
                    &caller.actor.id,
                    "procure",
                    "procure_non_stock_pr",
                    &pr_id,
                    "procure.non_stock_pr_converted",
                    p,
                )
            })
            .collect();

        let mut plan_with_id = po_plan;
        plan_with_id.explicit_id = Some(po_id);
        commit_po_plan_in_tx(tx, caller, plan_with_id, &pr_conversion_events)
    })?;
    let po_id = master_po.id.clone();

    let event = json!({
        "kind": "procure.requisitions_converted",
        "company": company.as_str(),
        "po_id": po_id,
        "requisition_ids": req.requisition_ids,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "purchase_order": po,
            "record": master_po,
            "converted_requisition_ids": req.requisition_ids,
        }),
        event,
    ))
}

/// Converts a single requisition by path ID into an issued Purchase Order.
pub fn convert_single_requisition_to_po(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req_id: &str,
    mut req: ConvertRequisitionsRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    if req.requisition_ids.is_empty() {
        req.requisition_ids.push(req_id.to_string());
    }
    convert_requisitions_to_po(db, caller, req)
}

/// Creates a Non-Stock Purchase Requisition, validating the Chart of Accounts expense account
/// and optional Work Order, recording `procure.non_stock_pr_created`, and optionally opening
/// a linked pending One-Time Vendor Request.
pub fn create_non_stock_pr(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req: CreateNonStockPrRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let default_company = resolve_company_code(db, caller.actor, None)?;
    enforce_write_any(lc, &default_company, None, PERMS_NON_STOCK_PR)?;

    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant_id = match trim_non_empty(req.plant_id.as_deref()) {
        Some(p) => PlantId::new(p),
        None => default_plant_for_company(db, &company)?,
    };
    enforce_write_any(lc, &company, Some(&plant_id), PERMS_NON_STOCK_PR)?;

    let description = req.description.trim().to_string();
    if description.is_empty() {
        return Err(ProcureServiceError::Validation(
            "A description is required for a non-stock purchase requisition.".into(),
        ));
    }
    let quantity = req.quantity.parse("quantity")?;
    if quantity <= Decimal::ZERO {
        return Err(ProcureServiceError::Validation(
            "Quantity must be greater than zero.".into(),
        ));
    }
    let estimated_unit_cost = req.estimated_unit_cost.parse("estimated_unit_cost")?;
    if estimated_unit_cost <= Decimal::ZERO {
        return Err(ProcureServiceError::Validation(
            "Estimated unit cost must be greater than zero.".into(),
        ));
    }
    let unit_raw = trim_non_empty(req.unit.as_deref()).unwrap_or_else(|| "EA".to_string());
    let unit = Unit::parse(&unit_raw).map_err(|_| {
        ProcureServiceError::Validation(format!(
            "Unsupported unit '{unit_raw}'; use a standard unit such as EA, HR, SET, KG, or FT."
        ))
    })?;
    let needed_by_date =
        NaiveDate::parse_from_str(req.needed_by_date.trim(), "%Y-%m-%d").map_err(|_| {
            ProcureServiceError::Validation(format!(
                "Invalid needed_by_date '{}'; expected YYYY-MM-DD.",
                req.needed_by_date.trim()
            ))
        })?;

    let expense_account = req.expense_account.trim().to_string();
    if expense_account.is_empty() {
        return Err(ProcureServiceError::Validation(
            "An expense account is required for a non-stock purchase requisition.".into(),
        ));
    }
    let (coa_populated, acct_opt) = db.with_reader(|conn| {
        let all = MasterStore::list_accounts(conn, company.as_str(), true)?;
        let found = MasterStore::get_account(conn, company.as_str(), &expense_account)?;
        Ok((!all.is_empty(), found))
    })?;
    if coa_populated {
        match acct_opt {
            None => {
                return Err(ProcureServiceError::Validation(format!(
                    "Expense account '{expense_account}' was not found in the Chart of Accounts for company '{}'.",
                    company.as_str()
                )));
            }
            Some(acct) if !acct.is_active => {
                return Err(ProcureServiceError::Validation(format!(
                    "Expense account '{expense_account}' ({}) is deactivated and cannot be used on a requisition.",
                    acct.name
                )));
            }
            Some(_) => {}
        }
    }

    let cost_center = trim_non_empty(req.cost_center.as_deref());
    let work_order_id = trim_non_empty(req.work_order_id.as_deref());
    if let Some(ref wo_id) = work_order_id {
        let wo_in_master = db.with_reader(|conn| {
            Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id)?
                .is_some_and(|s| s.data.company == company))
        })?;
        let wo_in_events = if wo_in_master {
            true
        } else {
            !db.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("wo".to_string()),
                aggregate_id: Some(wo_id.clone()),
                ..Default::default()
            })?
            .is_empty()
        };
        if !wo_in_events {
            return Err(ProcureServiceError::Validation(format!(
                "Work order '{wo_id}' was not found in company '{}'.",
                company.as_str()
            )));
        }
    }

    let urgency = trim_non_empty(req.urgency.as_deref())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "routine".to_string());
    if !matches!(urgency.as_str(), "routine" | "urgent" | "line_down") {
        return Err(ProcureServiceError::Validation(format!(
            "Unsupported urgency '{urgency}'; expected 'routine', 'urgent', or 'line_down'."
        )));
    }
    let justification = trim_non_empty(req.justification.as_deref());
    let preferred_vendor_id = trim_non_empty(req.preferred_vendor_id.as_deref());

    let vendor_currency = if let Some(ref vid) = preferred_vendor_id {
        db.with_reader(|conn| {
            if let Some(s) = MasterStore::get::<VendorRecord>(conn, vid)?
                && s.data.company == company
            {
                return Ok(Some(s.data.currency));
            }
            Ok(None)
        })?
    } else {
        None
    };
    let currency = match trim_non_empty(req.currency.as_deref()) {
        Some(code) => Currency::new(&code)?,
        None => match vendor_currency {
            Some(c) => c,
            None => company_currency(db, &company)?,
        },
    };

    let inline_otv_valid = if preferred_vendor_id.is_none() {
        if let Some(otv) = req.one_time_vendor {
            let vname = otv.name.trim().to_string();
            if vname.is_empty() {
                return Err(ProcureServiceError::Validation(
                    "One-time vendor name cannot be empty.".into(),
                ));
            }
            Some((vname, otv))
        } else {
            None
        }
    } else {
        None
    };

    let pr_seq = db.next_sequence(&format!("PR-NS-{}", company.as_str()))?;
    let pr_id = format!("PR-NS-{pr_seq:04}");
    let now_iso = Utc::now().to_rfc3339();

    let otv_record = if let Some((vname, otv)) = inline_otv_valid {
        let otv_seq = db.next_sequence(&format!("OTVR-{}", company.as_str()))?;
        let otv_id = format!("OTVR-{otv_seq:04}");
        Some(OneTimeVendorRequestRecord {
            id: otv_id,
            company: company.as_str().to_string(),
            vendor_name: vname,
            contact_name: trim_non_empty(otv.contact_name.as_deref()),
            email: trim_non_empty(otv.email.as_deref()),
            phone: trim_non_empty(otv.phone.as_deref()),
            tax_id: trim_non_empty(otv.tax_id.as_deref()),
            payment_terms_days: otv.payment_terms_days.unwrap_or(30),
            address: otv.address,
            justification: justification.clone(),
            notes: trim_non_empty(otv.notes.as_deref()),
            linked_pr_id: Some(pr_id.clone()),
            status: "pending".to_string(),
            requested_by: caller.actor.id.clone(),
            requested_at: now_iso.clone(),
            approved_by: None,
            approved_at: None,
            approved_vendor_id: None,
            rejected_by: None,
            rejected_at: None,
            rejection_reason: None,
        })
    } else {
        None
    };

    let pr_rec = PurchaseRequisitionRecord {
        id: pr_id.clone(),
        company: company.clone(),
        plant_id: plant_id.clone(),
        item_id: PartId::new("NON-STOCK"),
        qty: quantity,
        unit,
        needed_date: needed_by_date,
        source_planned_order_id: None,
        preferred_vendor_id: preferred_vendor_id.as_deref().map(VendorId::new),
        buyer: None,
        status: PurchaseRequisitionStatus::Open,
        converted_po_id: None,
        item_category: "non_stock".to_string(),
        description: Some(description.clone()),
        expense_account: Some(expense_account.clone()),
        cost_center: cost_center.clone(),
        work_order_id: work_order_id.clone(),
        estimated_unit_cost: Some(estimated_unit_cost),
        currency: Some(currency.as_str().to_string()),
    };

    let estimated_total = (quantity * estimated_unit_cost).round_dp(currency.minor_units());
    let non_stock_meta = NonStockPrMeta {
        pr_id: pr_id.clone(),
        company: company.as_str().to_string(),
        plant_id: plant_id.as_str().to_string(),
        description,
        quantity: quantity.normalize().to_string(),
        unit: unit.code().to_string(),
        estimated_unit_cost: estimated_unit_cost.normalize().to_string(),
        estimated_total: estimated_total.normalize().to_string(),
        needed_by_date: needed_by_date.to_string(),
        expense_account,
        cost_center,
        work_order_id,
        urgency,
        justification,
        requested_by: caller.actor.id.clone(),
        preferred_vendor_id,
        one_time_vendor_request_id: otv_record.as_ref().map(|r| r.id.clone()),
        created_at: now_iso,
    };

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &pr_rec)?;
        Ok(())
    })?;

    let mut events = Vec::new();
    if let Some(ref otv) = otv_record {
        events.push(EventEnvelope::new(
            company.clone(),
            Some(plant_id.clone()),
            &caller.actor.id,
            "procure",
            "one_time_vendor_request",
            &otv.id,
            "vendor.one_time_requested",
            serde_json::to_value(otv).map_err(|e| {
                ProcureServiceError::Internal(format!("serializing one-time vendor request: {e}"))
            })?,
        ));
    }
    events.push(EventEnvelope::new(
        company.clone(),
        Some(plant_id.clone()),
        &caller.actor.id,
        "procure",
        "procure_non_stock_pr",
        &pr_id,
        "procure.non_stock_pr_created",
        serde_json::to_value(&non_stock_meta).map_err(|e| {
            ProcureServiceError::Internal(format!("serializing non-stock PR metadata: {e}"))
        })?,
    ));
    db.append(&events)?;

    let event = json!({
        "kind": "procure.non_stock_pr_created",
        "company": company.as_str(),
        "pr_id": pr_id,
        "one_time_vendor_request_id": otv_record.as_ref().map(|r| r.id.as_str()),
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "requisition": pr_rec,
            "non_stock_meta": non_stock_meta,
            "one_time_vendor_request": otv_record,
        }),
        event,
    ))
}

/// Lists one-time vendor approval requests for a company, optionally filtered by status.
pub fn list_one_time_vendor_requests(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    query: OneTimeVendorListQuery,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let status_filter = trim_non_empty(query.status.as_deref()).map(|s| s.to_ascii_lowercase());
    if let Some(ref st) = status_filter
        && !matches!(st.as_str(), "pending" | "approved" | "rejected")
    {
        return Err(ProcureServiceError::Validation(format!(
            "Unsupported status filter '{st}'; expected 'pending', 'approved', or 'rejected'."
        )));
    }

    let otv_map = load_one_time_vendor_requests(db, &company)?;
    let requests: Vec<OneTimeVendorRequestRecord> = otv_map
        .into_values()
        .filter(|r| {
            status_filter
                .as_deref()
                .is_none_or(|st| r.status.eq_ignore_ascii_case(st))
        })
        .collect();
    let total = requests.len();

    Ok(ProcureOutcome::ok(json!({
        "company": company.as_str(),
        "requests": requests,
        "total": total,
    })))
}

/// Creates a standalone pending one-time vendor request, optionally linked to a requisition.
pub fn create_one_time_vendor_request(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req: CreateOneTimeVendorRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let default_company = resolve_company_code(db, caller.actor, None)?;
    enforce_write_any(lc, &default_company, None, PERMS_OTV_REQUEST)?;

    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_OTV_REQUEST)?;

    let vendor_name = req.vendor_name.trim().to_string();
    if vendor_name.is_empty() {
        return Err(ProcureServiceError::Validation(
            "Vendor name is required for a one-time vendor request.".into(),
        ));
    }

    let linked_pr_id = trim_non_empty(req.linked_pr_id.as_deref());
    if let Some(ref pr_id) = linked_pr_id {
        let exists = db.with_reader(|conn| {
            Ok(MasterStore::get::<PurchaseRequisitionRecord>(conn, pr_id)?
                .is_some_and(|s| s.data.company == company))
        })?;
        if !exists {
            return Err(ProcureServiceError::Validation(format!(
                "Linked purchase requisition '{pr_id}' was not found in company '{}'.",
                company.as_str()
            )));
        }
    }

    let otv_seq = db.next_sequence(&format!("OTVR-{}", company.as_str()))?;
    let otv_id = format!("OTVR-{otv_seq:04}");
    let record = OneTimeVendorRequestRecord {
        id: otv_id.clone(),
        company: company.as_str().to_string(),
        vendor_name,
        contact_name: trim_non_empty(req.contact_name.as_deref()),
        email: trim_non_empty(req.email.as_deref()),
        phone: trim_non_empty(req.phone.as_deref()),
        tax_id: trim_non_empty(req.tax_id.as_deref()),
        payment_terms_days: req.payment_terms_days.unwrap_or(30),
        address: req.address,
        justification: trim_non_empty(req.justification.as_deref()),
        notes: trim_non_empty(req.notes.as_deref()),
        linked_pr_id,
        status: "pending".to_string(),
        requested_by: caller.actor.id.clone(),
        requested_at: Utc::now().to_rfc3339(),
        approved_by: None,
        approved_at: None,
        approved_vendor_id: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        "procure",
        "one_time_vendor_request",
        &otv_id,
        "vendor.one_time_requested",
        serde_json::to_value(&record).map_err(|e| {
            ProcureServiceError::Internal(format!("serializing one-time vendor request: {e}"))
        })?,
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "vendor.one_time_requested",
        "company": company.as_str(),
        "request_id": otv_id,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({ "request": record }),
        event,
    ))
}

/// Approves a pending one-time vendor request, creates the corresponding vendor master record,
/// and links the new vendor back onto any associated requisition.
pub fn approve_one_time_vendor_request(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req_id: &str,
    req: ApproveOneTimeVendorRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let default_company = resolve_company_code(db, caller.actor, None)?;
    enforce_write_any(lc, &default_company, None, PERMS_OTV_DECISION)?;

    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_OTV_DECISION)?;

    let otv_map = load_one_time_vendor_requests(db, &company)?;
    let mut otv = otv_map.get(req_id.trim()).cloned().ok_or_else(|| {
        ProcureServiceError::NotFound(format!("One-time vendor request '{req_id}' was not found."))
    })?;
    if otv.status != "pending" {
        return Err(ProcureServiceError::Conflict(format!(
            "One-time vendor request '{}' is already '{}' and cannot be approved.",
            otv.id, otv.status
        )));
    }

    let vendor_id_str = match trim_non_empty(req.vendor_id.as_deref()) {
        Some(id) => id,
        None => {
            let seq = db.next_sequence(&format!("OTV-{}", company.as_str()))?;
            format!("OTV-{seq:04}")
        }
    };
    let vendor_exists =
        db.with_reader(|conn| Ok(MasterStore::get::<VendorRecord>(conn, &vendor_id_str)?.is_some()))?;
    if vendor_exists {
        return Err(ProcureServiceError::Conflict(format!(
            "Vendor '{vendor_id_str}' already exists."
        )));
    }

    let vendor_code =
        trim_non_empty(req.vendor_code.as_deref()).unwrap_or_else(|| vendor_id_str.clone());
    let currency = match trim_non_empty(req.currency.as_deref()) {
        Some(code) => Currency::new(&code)?,
        None => company_currency(db, &company)?,
    };

    let vendor = VendorRecord {
        id: VendorId::new(&vendor_id_str),
        company: company.clone(),
        code: vendor_code,
        name: otv.vendor_name.clone(),
        email: otv.email.clone(),
        phone: otv.phone.clone(),
        address: otv.address.as_ref().map(FlexAddress::to_postal_address),
        currency,
        payment_terms_days: req.payment_terms_days.unwrap_or(otv.payment_terms_days),
        tax_id_tin: otv.tax_id.clone(),
        legal_entity_type: Some("one_time_vendor".to_string()),
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: trim_non_empty(req.default_expense_account.as_deref())
            .map(AccountCode::new),
        is_subcontractor: false,
        intercompany_partner: None,
    };

    let mut updated_pr_id: Option<String> = None;
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &vendor)?;
        if let Some(ref pr_id) = otv.linked_pr_id
            && let Some(mut stored_pr) = MasterStore::get::<PurchaseRequisitionRecord>(tx, pr_id)?
            && stored_pr.data.company == company
        {
            stored_pr.data.preferred_vendor_id = Some(vendor.id.clone());
            MasterStore::update(tx, &stored_pr.data, stored_pr.version)?;
            updated_pr_id = Some(pr_id.clone());
        }
        Ok(())
    })?;

    let approved_at = Utc::now().to_rfc3339();
    otv.status = "approved".to_string();
    otv.approved_by = Some(caller.actor.id.clone());
    otv.approved_at = Some(approved_at.clone());
    otv.approved_vendor_id = Some(vendor_id_str.clone());

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        "procure",
        "one_time_vendor_request",
        &otv.id,
        "vendor.one_time_approved",
        json!({
            "request_id": otv.id,
            "approved_vendor_id": vendor_id_str,
            "approved_by": caller.actor.id,
            "approved_at": approved_at,
            "updated_pr_id": updated_pr_id,
            "notes": trim_non_empty(req.notes.as_deref()),
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "vendor.one_time_approved",
        "company": company.as_str(),
        "request_id": otv.id,
        "vendor_id": vendor.id.as_str(),
        "updated_pr_id": updated_pr_id,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({
            "request": otv,
            "vendor": vendor,
            "updated_pr_id": updated_pr_id,
        }),
        event,
    ))
}

/// Rejects a pending one-time vendor request with an auditable reason.
pub fn reject_one_time_vendor_request(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    req_id: &str,
    req: RejectOneTimeVendorRequest,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let default_company = resolve_company_code(db, caller.actor, None)?;
    enforce_write_any(lc, &default_company, None, PERMS_OTV_DECISION)?;

    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lc, &company, None, PERMS_OTV_DECISION)?;

    let reason = req.reason.trim().to_string();
    if reason.is_empty() {
        return Err(ProcureServiceError::Validation(
            "A rejection reason is required when rejecting a one-time vendor request.".into(),
        ));
    }

    let otv_map = load_one_time_vendor_requests(db, &company)?;
    let mut otv = otv_map.get(req_id.trim()).cloned().ok_or_else(|| {
        ProcureServiceError::NotFound(format!("One-time vendor request '{req_id}' was not found."))
    })?;
    if otv.status != "pending" {
        return Err(ProcureServiceError::Conflict(format!(
            "One-time vendor request '{}' is already '{}' and cannot be rejected.",
            otv.id, otv.status
        )));
    }

    let rejected_at = Utc::now().to_rfc3339();
    otv.status = "rejected".to_string();
    otv.rejected_by = Some(caller.actor.id.clone());
    otv.rejected_at = Some(rejected_at.clone());
    otv.rejection_reason = Some(reason.clone());

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        &caller.actor.id,
        "procure",
        "one_time_vendor_request",
        &otv.id,
        "vendor.one_time_rejected",
        json!({
            "request_id": otv.id,
            "rejected_by": caller.actor.id,
            "rejected_at": rejected_at,
            "reason": reason,
        }),
    );
    db.append(&[ev])?;

    let event = json!({
        "kind": "vendor.one_time_rejected",
        "company": company.as_str(),
        "request_id": otv.id,
        "actor": caller.actor.id,
    });
    Ok(ProcureOutcome::with_event(
        json!({ "request": otv }),
        event,
    ))
}

/// Aggregates open purchase requisitions, draft purchase orders awaiting issue,
/// and pending one-time vendor requests into the buyer approval queue.
pub fn get_buyer_queue(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    query: BuyerQueueQuery,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let plant_filter = trim_non_empty(query.plant.as_deref());
    if let Some(ref pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !caller.actor.can_access_scope(&company, Some(&pid)) {
            return Err(ProcureServiceError::Forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let all_prs = list_all_master::<PurchaseRequisitionRecord>(db, &company)?;
    let all_pos = list_all_master::<PurchaseOrderRecord>(db, &company)?;
    let all_vendors = list_all_master::<VendorRecord>(db, &company)?;
    let all_items = list_all_master::<ItemRecord>(db, &company)?;
    let ns_meta_map = load_non_stock_pr_meta_map(db, &company)?;
    let otv_map = load_one_time_vendor_requests(db, &company)?;

    let vendor_names: BTreeMap<String, String> = all_vendors
        .iter()
        .map(|v| (v.id.as_str().to_string(), v.name.clone()))
        .collect();
    let item_costs: BTreeMap<String, Decimal> = all_items
        .iter()
        .map(|i| (i.id.as_str().to_string(), i.standard_unit_cost_6dp))
        .collect();

    let mut prs_by_po: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pr in &all_prs {
        if let Some(ref po_id) = pr.converted_po_id {
            prs_by_po.entry(po_id.clone()).or_default().push(pr.id.clone());
        }
    }

    let mut open_requisitions = Vec::new();
    let mut non_stock_pr_count = 0usize;
    let mut total_queue_value = Decimal::ZERO;

    for pr in &all_prs {
        if !matches!(
            pr.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) || pr.converted_po_id.is_some()
        {
            continue;
        }
        if !caller.actor.can_access_scope(&company, Some(&pr.plant_id)) {
            continue;
        }
        if let Some(ref pl) = plant_filter
            && pr.plant_id.as_str() != pl
        {
            continue;
        }
        let meta = ns_meta_map.get(&pr.id);
        let is_non_stock = is_non_stock_po_line_category(&pr.item_category) || meta.is_some();
        if is_non_stock {
            non_stock_pr_count += 1;
        }
        let unit_cost = pr
            .estimated_unit_cost
            .or_else(|| {
                if !is_non_stock {
                    item_costs.get(pr.item_id.as_str()).copied()
                } else {
                    None
                }
            })
            .unwrap_or(Decimal::ZERO);
        let estimated_total = (unit_cost * pr.qty).round_dp(2);
        total_queue_value += estimated_total;

        let pending_otv = find_pending_otv_for_pr(&otv_map, &pr.id, meta);
        let pending_otv_id = pending_otv.map(|r| r.id.clone());
        let ready_to_convert = pending_otv.is_none();
        let preferred_vendor_name = pr
            .preferred_vendor_id
            .as_ref()
            .and_then(|vid| vendor_names.get(vid.as_str()).cloned());

        open_requisitions.push(json!({
            "id": pr.id,
            "pr_id": pr.id,
            "company": pr.company.as_str(),
            "plant_id": pr.plant_id.as_str(),
            "item_id": pr.item_id.as_str(),
            "description": pr
                .description
                .as_deref()
                .or_else(|| meta.map(|m| m.description.as_str())),
            "qty": pr.qty.normalize().to_string(),
            "unit": pr.unit.code(),
            "needed_date": pr.needed_date.to_string(),
            "status": pr.status.as_str(),
            "item_category": pr.item_category,
            "preferred_vendor_id": pr.preferred_vendor_id.as_ref().map(VendorId::as_str),
            "preferred_vendor_name": preferred_vendor_name,
            "is_non_stock": is_non_stock,
            "expense_account": pr
                .expense_account
                .as_deref()
                .or_else(|| meta.map(|m| m.expense_account.as_str())),
            "cost_center": pr
                .cost_center
                .as_deref()
                .or_else(|| meta.and_then(|m| m.cost_center.as_deref())),
            "work_order_id": pr
                .work_order_id
                .as_deref()
                .or_else(|| meta.and_then(|m| m.work_order_id.as_deref())),
            "urgency": meta.map(|m| m.urgency.as_str()).unwrap_or("routine"),
            "justification": meta.and_then(|m| m.justification.as_deref()),
            "requested_by": meta.map(|m| m.requested_by.as_str()),
            "estimated_unit_cost": unit_cost.normalize().to_string(),
            "estimated_total": estimated_total.normalize().to_string(),
            "pending_one_time_vendor_request_id": pending_otv_id,
            "ready_to_convert": ready_to_convert,
            "requisition": pr,
        }));
    }

    let mut draft_purchase_orders = Vec::new();
    for po in &all_pos {
        if po.status != PurchaseOrderStatus::Draft {
            continue;
        }
        if !caller.actor.can_access_scope(&company, Some(&po.plant_id)) {
            continue;
        }
        if let Some(ref pl) = plant_filter
            && po.plant_id.as_str() != pl
        {
            continue;
        }
        let total_value = po
            .lines
            .iter()
            .fold(Decimal::ZERO, |acc, l| acc + (l.qty_ordered * l.unit_cost))
            .round_dp(po.currency.minor_units());
        total_queue_value += total_value;
        let is_non_stock = po
            .lines
            .iter()
            .any(|l| is_non_stock_po_line_category(&l.item_category));
        let mut linked_wos: BTreeSet<String> = BTreeSet::new();
        if let Some(ref wo) = po.parent_wo_id {
            linked_wos.insert(wo.clone());
        }
        for l in &po.lines {
            if let Some(ref wo) = l.work_order_id {
                linked_wos.insert(wo.clone());
            }
        }
        let linked_pr_ids = prs_by_po.get(&po.id).cloned().unwrap_or_default();
        let vendor_name = vendor_names.get(po.vendor_id.as_str()).cloned();

        draft_purchase_orders.push(json!({
            "id": po.id,
            "po_id": po.id,
            "company": po.company.as_str(),
            "plant_id": po.plant_id.as_str(),
            "vendor_id": po.vendor_id.as_str(),
            "vendor_name": vendor_name,
            "order_date": po.order_date.to_string(),
            "expected_date": po.expected_date.map(|d| d.to_string()),
            "currency": po.currency.as_str(),
            "status": po.status.as_str(),
            "line_count": po.lines.len(),
            "total_value": total_value.normalize().to_string(),
            "is_non_stock": is_non_stock,
            "linked_pr_ids": linked_pr_ids,
            "linked_work_order_ids": linked_wos.into_iter().collect::<Vec<_>>(),
            "purchase_order": po,
        }));
    }

    let pending_one_time_vendors: Vec<OneTimeVendorRequestRecord> = otv_map
        .into_values()
        .filter(|r| r.status == "pending")
        .collect();

    let summary = json!({
        "open_pr_count": open_requisitions.len(),
        "non_stock_pr_count": non_stock_pr_count,
        "draft_po_count": draft_purchase_orders.len(),
        "pending_vendor_count": pending_one_time_vendors.len(),
        "total_queue_value": total_queue_value.round_dp(2).normalize().to_string(),
    });

    Ok(ProcureOutcome::ok(json!({
        "company": company.as_str(),
        "open_requisitions": open_requisitions,
        "draft_purchase_orders": draft_purchase_orders,
        "pending_one_time_vendors": pending_one_time_vendors,
        "summary": summary,
    })))
}

/// Returns the end-to-end audit trail for a non-stock purchase requisition across
/// one-time vendor approval, vendor master, PO, receipts, GL journals, and linked WO.
pub fn get_non_stock_trace(
    db: &TenantDb,
    caller: ProcureCaller<'_>,
    pr_id: &str,
    query: NonStockTraceQuery,
) -> ProcureServiceResult<ProcureOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lc, &company)?;

    let pr_trim = pr_id.trim().to_string();
    let requisition = db.with_reader(|conn| {
        Ok(MasterStore::get::<PurchaseRequisitionRecord>(conn, &pr_trim)?
            .filter(|s| s.data.company == company)
            .map(|s| s.data))
    })?;
    let ns_meta_map = load_non_stock_pr_meta_map(db, &company)?;
    let non_stock_meta = ns_meta_map.get(&pr_trim).cloned();

    if requisition.is_none() && non_stock_meta.is_none() {
        return Err(ProcureServiceError::NotFound(format!(
            "Non-stock requisition '{pr_trim}' was not found in company '{}'.",
            company.as_str()
        )));
    }

    let otv_map = load_one_time_vendor_requests(db, &company)?;
    let one_time_vendor_request =
        find_otv_for_pr(&otv_map, &pr_trim, non_stock_meta.as_ref()).cloned();

    let conv_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("procure_non_stock_pr".to_string()),
        aggregate_id: Some(pr_trim.clone()),
        event_type: Some("procure.non_stock_pr_converted".to_string()),
        ..Default::default()
    })?;
    let converted_po_id = requisition
        .as_ref()
        .and_then(|r| r.converted_po_id.clone())
        .or_else(|| {
            conv_events
                .last()
                .and_then(|ev| ev.payload.get("po_id").and_then(|v| v.as_str()))
                .map(ToOwned::to_owned)
        });
    let converted_line_no = conv_events
        .last()
        .and_then(|ev| ev.payload.get("line_no").and_then(|v| v.as_u64()))
        .map(|n| n as u32);

    let purchase_order = if let Some(ref po_id) = converted_po_id {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<PurchaseOrderRecord>(conn, po_id)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })?
    } else {
        None
    };

    let vendor_id = purchase_order
        .as_ref()
        .map(|po| po.vendor_id.as_str().to_string())
        .or_else(|| {
            requisition
                .as_ref()
                .and_then(|r| r.preferred_vendor_id.as_ref())
                .map(|v| v.as_str().to_string())
        })
        .or_else(|| {
            one_time_vendor_request
                .as_ref()
                .and_then(|o| o.approved_vendor_id.clone())
        });
    let vendor = if let Some(ref vid) = vendor_id {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<VendorRecord>(conn, vid)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })?
    } else {
        None
    };

    let all_ns_receipt_events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("procure_non_stock_pr".to_string()),
        event_type: Some("procure.non_stock_received".to_string()),
        ..Default::default()
    })?;
    let mut receipts = Vec::new();
    let mut target_je_ids: BTreeSet<String> = BTreeSet::new();
    let mut qty_received_total = Decimal::ZERO;
    for ev in &all_ns_receipt_events {
        let ev_pr = ev.payload.get("pr_id").and_then(|v| v.as_str());
        let ev_po = ev.payload.get("po_id").and_then(|v| v.as_str());
        let ev_line = ev
            .payload
            .get("line_no")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32);
        let matches_pr = ev_pr == Some(pr_trim.as_str())
            || ev.aggregate_id == pr_trim
            || (converted_po_id.as_deref().is_some()
                && ev_po == converted_po_id.as_deref()
                && (converted_line_no.is_none() || ev_line == converted_line_no));
        if matches_pr {
            if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                target_je_ids.insert(je_id.to_string());
            }
            if let Some(q) = ev
                .payload
                .get("qty_received")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<Decimal>().ok())
            {
                qty_received_total += q;
            }
            receipts.push(ev.payload.clone());
        }
    }

    let mut journal_entries: Vec<JournalEntry> = Vec::new();
    if !target_je_ids.is_empty() {
        let je_events = db.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.posted".to_string()),
            ..Default::default()
        })?;
        for ev in je_events {
            if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload)
                && target_je_ids.contains(&je.id)
            {
                journal_entries.push(je);
            }
        }
    }

    let wo_id = requisition
        .as_ref()
        .and_then(|r| r.work_order_id.clone())
        .or_else(|| non_stock_meta.as_ref().and_then(|m| m.work_order_id.clone()))
        .or_else(|| {
            purchase_order.as_ref().and_then(|po| {
                po.lines
                    .iter()
                    .find(|l| converted_line_no.is_none_or(|n| l.line_no == n))
                    .and_then(|l| l.work_order_id.clone())
            })
        });
    let work_order = if let Some(ref wid) = wo_id {
        db.with_reader(|conn| {
            Ok(MasterStore::get::<WorkOrderRecord>(conn, wid)?
                .filter(|s| s.data.company == company)
                .map(|s| s.data))
        })?
    } else {
        None
    };

    let qty_ordered = requisition
        .as_ref()
        .map(|r| r.qty)
        .or_else(|| {
            non_stock_meta
                .as_ref()
                .and_then(|m| m.quantity.parse::<Decimal>().ok())
        })
        .unwrap_or(Decimal::ZERO);
    let total_gl_posted: Decimal = journal_entries
        .iter()
        .flat_map(|je| je.lines.iter())
        .map(|l| l.debit)
        .sum();
    let gl_balanced = journal_entries
        .iter()
        .all(|je| je.validate_balanced().is_ok());

    let pr_status_str = requisition
        .as_ref()
        .map(|r| r.status.as_str())
        .unwrap_or("open");
    let stage = if pr_status_str == "cancelled" {
        "cancelled"
    } else if pr_status_str == "rejected" {
        "rejected"
    } else if one_time_vendor_request
        .as_ref()
        .is_some_and(|o| o.status == "pending")
    {
        "pending_vendor_approval"
    } else if purchase_order.is_none() {
        "open_requisition"
    } else if qty_received_total >= qty_ordered
        && qty_ordered > Decimal::ZERO
        && !journal_entries.is_empty()
    {
        "received_and_posted"
    } else if qty_received_total > Decimal::ZERO {
        "partially_received"
    } else {
        "ordered"
    };

    let status_summary = json!({
        "stage": stage,
        "pr_status": pr_status_str,
        "one_time_vendor_status": one_time_vendor_request.as_ref().map(|o| o.status.as_str()),
        "vendor_id": vendor.as_ref().map(|v| v.id.as_str()),
        "po_id": purchase_order.as_ref().map(|po| po.id.as_str()),
        "po_status": purchase_order.as_ref().map(|po| po.status.as_str()),
        "qty_ordered": qty_ordered.normalize().to_string(),
        "qty_received": qty_received_total.normalize().to_string(),
        "receipt_count": receipts.len(),
        "journal_entry_count": journal_entries.len(),
        "total_gl_posted": total_gl_posted.normalize().to_string(),
        "gl_balanced": gl_balanced,
        "work_order_id": work_order.as_ref().map(|w| w.id.as_str()),
        "work_order_actual_outside_cost": work_order.as_ref().map(|w| w.actual_outside_cost.normalize().to_string()),
        "complete": stage == "received_and_posted",
    });

    Ok(ProcureOutcome::ok(json!({
        "pr_id": pr_trim,
        "requisition": requisition,
        "non_stock_meta": non_stock_meta,
        "one_time_vendor_request": one_time_vendor_request,
        "vendor": vendor,
        "purchase_order": purchase_order,
        "receipts": receipts,
        "journal_entries": journal_entries,
        "work_order": work_order,
        "status_summary": status_summary,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PoStatus, PurchaseOrder};
    use bomcad_erp_core::{Actor, CompanyCode, ErpError, Role};
    use bomcad_master::{BusinessProfile, CompanyRecord, PlantRecord, PostalAddress};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn seed_pr_batch_db() -> (TenantDb, CompanyCode) {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let mk_pr = |id: &str, plant: &str, item: &str, qty: i64| PurchaseRequisitionRecord {
            id: id.into(),
            company: co.clone(),
            plant_id: PlantId::new(plant),
            item_id: PartId::new(item),
            qty: Decimal::from(qty),
            unit: Unit::Ea,
            needed_date: d(2026, 7, 15),
            source_planned_order_id: None,
            preferred_vendor_id: Some(VendorId::new("V-1")),
            buyer: Some("buyer".into()),
            status: PurchaseRequisitionStatus::Open,
            converted_po_id: None,
            item_category: "stock".into(),
            description: Some(format!("{item} stock")),
            expense_account: None,
            cost_center: None,
            work_order_id: None,
            estimated_unit_cost: Some(Decimal::from(5)),
            currency: Some("USD".into()),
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
            for (pid, name) in [("P100", "Plant 100"), ("P200", "Plant 200")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: co.clone(),
                        name: name.into(),
                        address: PostalAddress::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "US".into(),
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &VendorRecord {
                    id: VendorId::new("V-1"),
                    company: co.clone(),
                    code: "V-1".into(),
                    name: "Fastener Supply".into(),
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
            MasterStore::create(tx, &mk_pr("PR-P100-A", "P100", "BOLT-M8", 10))?;
            MasterStore::create(tx, &mk_pr("PR-P100-B", "P100", "NUT-M8", 20))?;
            MasterStore::create(tx, &mk_pr("PR-P200-A", "P200", "WASHER-M8", 30))?;
            Ok(())
        })
        .expect("seed PR batch db");
        (db, co)
    }

    #[test]
    fn convert_requisitions_enforces_rbac_per_plant_and_rejects_mixed_plants() {
        let (db, co) = seed_pr_batch_db();

        let p100_buyer = Actor {
            id: "buyer-p100".into(),
            display_name: "P100 Buyer".into(),
            roles: vec![Role::Buyer],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![PlantId::new("P100")],
        };
        let p100_caller = ProcureCaller {
            actor: &p100_buyer,
            display_name: "P100 Buyer",
            is_agent: false,
        };

        // P100-scoped buyer converting [PR-P100-A, PR-P200-A] is rejected with 403 Unauthorized.
        let rbac_err = convert_requisitions_to_po(
            &db,
            p100_caller,
            ConvertRequisitionsRequest {
                company: Some("US01".into()),
                requisition_ids: vec!["PR-P100-A".into(), "PR-P200-A".into()],
                vendor_id: Some("V-1".into()),
                order_date: Some("2026-07-01".into()),
                expected_date: Some("2026-07-15".into()),
                currency: Some("USD".into()),
                fx_rate_to_functional: None,
            },
        )
        .expect_err("P100 buyer converting P200 PR must be forbidden");
        assert!(matches!(
            rbac_err,
            ProcureServiceError::Forbidden(_)
                | ProcureServiceError::Erp(ErpError::Unauthorized { .. })
        ));

        // Multi-plant buyer converting mixed-plant PRs is rejected with 422 Validation.
        let multi_buyer = Actor {
            id: "buyer-all".into(),
            display_name: "Multi-Plant Buyer".into(),
            roles: vec![Role::Buyer],
            allowed_companies: vec![co.clone()],
            allowed_plants: vec![PlantId::new("P100"), PlantId::new("P200")],
        };
        let multi_caller = ProcureCaller {
            actor: &multi_buyer,
            display_name: "Multi-Plant Buyer",
            is_agent: false,
        };
        let mixed_err = convert_requisitions_to_po(
            &db,
            multi_caller,
            ConvertRequisitionsRequest {
                company: Some("US01".into()),
                requisition_ids: vec!["PR-P100-A".into(), "PR-P200-A".into()],
                vendor_id: Some("V-1".into()),
                order_date: Some("2026-07-01".into()),
                expected_date: Some("2026-07-15".into()),
                currency: Some("USD".into()),
                fx_rate_to_functional: None,
            },
        )
        .expect_err("mixed-plant batch must fail validation");
        assert!(matches!(mixed_err, ProcureServiceError::Validation(_)));

        // Same-plant batch conversion succeeds and approves the PO cleanly in EventStore.
        let ok = convert_requisitions_to_po(
            &db,
            p100_caller,
            ConvertRequisitionsRequest {
                company: Some("US01".into()),
                requisition_ids: vec!["PR-P100-A".into(), "PR-P100-B".into()],
                vendor_id: Some("V-1".into()),
                order_date: Some("2026-07-01".into()),
                expected_date: Some("2026-07-15".into()),
                currency: Some("USD".into()),
                fx_rate_to_functional: None,
            },
        )
        .expect("same-plant batch conversion succeeds");

        let po_id = ok.data["purchase_order"]["id"]
            .as_str()
            .expect("po id")
            .to_string();
        let replayed = PurchaseOrder::replay_from_store_for_company(&db, &co, &po_id)
            .expect("replay converted PO");
        assert_eq!(replayed.status, PoStatus::Approved);
        assert_eq!(replayed.plant, PlantId::new("P100"));
        assert_eq!(replayed.lines.len(), 2);

        let master_po = db
            .with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, &po_id))
            .expect("read master PO")
            .expect("master PO exists")
            .data;
        assert_eq!(master_po.status, PurchaseOrderStatus::Issued);
        for pr_id in ["PR-P100-A", "PR-P100-B"] {
            let pr = db
                .with_reader(|conn| MasterStore::get::<PurchaseRequisitionRecord>(conn, pr_id))
                .expect("read PR")
                .expect("PR exists")
                .data;
            assert_eq!(pr.status, PurchaseRequisitionStatus::Converted);
            assert_eq!(pr.converted_po_id.as_deref(), Some(po_id.as_str()));
        }
        let untouched = db
            .with_reader(|conn| MasterStore::get::<PurchaseRequisitionRecord>(conn, "PR-P200-A"))
            .expect("read P200 PR")
            .expect("P200 PR exists")
            .data;
        assert_eq!(untouched.status, PurchaseRequisitionStatus::Open);
    }
}
