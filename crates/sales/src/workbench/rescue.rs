//! Executable sales order rescue workarounds: split line, swap SKU, override fulfillment plant,
//! and in-place 3D variant reconfiguration.

use std::collections::BTreeMap;
use std::path::Path;

use bomcad_configurator::{
    ConfiguratorError, DynamicFamilyCatalog, deserialize_decimal_flex,
    deserialize_opt_decimal_flex,
};
use bomcad_erp_core::{Actor, CompanyCode, ErpError, EventEnvelope, EventStore, PartId};
use bomcad_ledger::StockLedger;
use bomcad_master::{
    ItemRecord, MasterStore, PlantRecord, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus,
    has_master_schema,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::workbench::configurator::execute_live_configuration;
use crate::workbench::custom_families::{
    build_family_catalog_for_company, resolve_model_from_catalog,
};
use crate::workbench::diagnostics::{
    configured_variant_clash_reason, evaluate_sales_order_diagnostics_with_members,
    is_blocking_material_status,
};
use crate::workbench::{
    PERMS_ORDER_RESCUE_WRITE, PERMS_RECONFIGURE_WRITE, SALES_WORKBENCH_WRITER_ID, WorkbenchCaller,
    WorkbenchError, WorkbenchMember, WorkbenchResult, append_so_audit_note, check_any_permission,
    effective_line_plant, ensure_human_actor, ensure_line_config_object,
    ensure_sales_order_editable, load_customer_for_order, load_sales_order_for_company,
    normalize_opt_text, parse_optional_date, resolve_company_code, sales_order_total_value,
};
use crate::{SalesOrder, SalesOrderLine};

/// Propagates updated master order lines and terminal/shipped status to the event-sourced
/// `SalesOrder` aggregate whenever the order already exists in `EventStore`.
pub fn sync_sales_order_lines_to_event_store(
    db: &TenantDb,
    company: &CompanyCode,
    updated: &SalesOrderRecord,
    actor_id: &str,
) -> WorkbenchResult<()> {
    if updated.lines.is_empty() {
        return Ok(());
    }
    let Ok(mut so) = SalesOrder::replay_from_store_for_company(db, company, &updated.id) else {
        return Ok(());
    };
    let synced_lines: Vec<SalesOrderLine> = updated
        .lines
        .iter()
        .map(|l| {
            let existing = so.lines.iter().find(|sl| sl.line_no == l.line_no);
            let same_part = existing.is_some_and(|e| e.part_id == l.item_id);
            SalesOrderLine {
                line_no: l.line_no,
                part_id: l.item_id.clone(),
                description: if l.description.trim().is_empty() {
                    l.item_id.as_str().to_string()
                } else {
                    l.description.clone()
                },
                ordered_qty: l.qty_ordered,
                allocated_qty: if same_part {
                    existing.map_or(Decimal::ZERO, |e| e.allocated_qty)
                } else {
                    Decimal::ZERO
                },
                shipped_qty: existing.map_or(l.qty_shipped, |e| e.shipped_qty.max(l.qty_shipped)),
                invoiced_qty: existing.map_or(Decimal::ZERO, |e| e.invoiced_qty),
                unit: l.unit,
                list_unit_price: l.unit_price,
                discount_pct: Decimal::ZERO,
                net_unit_price: l.unit_price,
                line_total: (l.qty_ordered * l.unit_price).round_dp(2),
                commodity_code: if same_part {
                    existing.and_then(|e| e.commodity_code.clone())
                } else {
                    None
                },
                wbs_id: l.wbs_id.clone(),
                source_plant: Some(effective_line_plant(updated, l)),
                fulfillment_path: if same_part {
                    existing.and_then(|e| e.fulfillment_path)
                } else {
                    None
                },
                promised_date: crate::orders_service::line_promise(updated, l, existing),
            }
        })
        .collect();
    let new_status = match updated.status {
        SalesOrderStatus::Shipped
            if so.status != crate::SalesOrderStatus::PartiallyShipped =>
        {
            Some(crate::SalesOrderStatus::Shipped)
        }
        SalesOrderStatus::Invoiced => Some(crate::SalesOrderStatus::Invoiced),
        SalesOrderStatus::Closed => Some(crate::SalesOrderStatus::Closed),
        SalesOrderStatus::Cancelled => Some(crate::SalesOrderStatus::Cancelled),
        _ => None,
    };
    let sync_actor = Actor::system_admin(actor_id);
    so.sync_lines(
        synced_lines,
        new_status,
        &sync_actor,
        db,
        SALES_WORKBENCH_WRITER_ID,
    )?;
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
pub struct SplitSalesOrderLineRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub line_no: u32,
    #[serde(
        alias = "quantity",
        alias = "qty",
        deserialize_with = "deserialize_decimal_flex"
    )]
    pub ship_now_qty: Decimal,
    #[serde(default)]
    pub backorder_requested_date: Option<String>,
    #[serde(default)]
    pub split_to_new_order: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SplitLineOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SwapSalesOrderLineSkuRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "item_id", alias = "part_id", alias = "new_item_id")]
    pub substitute_item_id: String,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SwapSkuOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OverrideSalesOrderLinePlantRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(alias = "plant_id", alias = "plant")]
    pub fulfillment_plant_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PlantOverrideOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReconfigureSalesOrderLineRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "family_code")]
    pub family_id: Option<String>,
    #[serde(default)]
    pub selections: BTreeMap<String, Value>,
    #[serde(default)]
    pub options: Option<BTreeMap<String, Value>>,
    #[serde(default, deserialize_with = "deserialize_opt_decimal_flex")]
    pub qty: Option<Decimal>,
    #[serde(default, alias = "fulfillment_plant_id")]
    pub plant_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReconfigureLineOutcome {
    pub payload: Value,
    pub events: Vec<Value>,
}

/// Splits a sales order line into a retained quantity and a backorder remainder on a new schedule
/// line or child backorder order (`{id}-BO{n}`).
pub fn split_sales_order_line(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    req: SplitSalesOrderLineRequest,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<SplitLineOutcome> {
    ensure_human_actor(caller, "split sales order lines")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_any_permission(caller.actor, PERMS_ORDER_RESCUE_WRITE, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_any_permission(
        caller.actor,
        PERMS_ORDER_RESCUE_WRITE,
        &company,
        Some(&stored.data.plant_id),
    )?;

    ensure_sales_order_editable(&stored.data, "split a line")?;
    stored.data.check_service_change(req.line_no)?;

    let backorder_requested_date = parse_optional_date(
        req.backorder_requested_date.as_deref(),
        "backorder_requested_date",
    )?;
    let notes_clean = normalize_opt_text(req.notes);

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == req.line_no)
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "line {} not found on sales order '{}'",
                req.line_no, updated.id
            ))
        })?;

    let orig_line = updated.lines[line_idx].clone();
    if req.ship_now_qty <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(
            "ship_now_qty must be greater than zero".into(),
        ));
    }
    if req.ship_now_qty >= orig_line.qty_ordered {
        return Err(WorkbenchError::Validation(format!(
            "ship_now_qty ({}) must be strictly less than current line quantity ({})",
            req.ship_now_qty.normalize(),
            orig_line.qty_ordered.normalize()
        )));
    }
    if req.ship_now_qty < orig_line.qty_shipped {
        return Err(WorkbenchError::Validation(format!(
            "ship_now_qty ({}) cannot be less than already-shipped quantity ({})",
            req.ship_now_qty.normalize(),
            orig_line.qty_shipped.normalize()
        )));
    }

    let ship_now_qty = req.ship_now_qty.normalize();
    let backorder_qty = (orig_line.qty_ordered - ship_now_qty).normalize();
    if backorder_qty <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(
            "backorder remainder must be greater than zero".into(),
        ));
    }

    let ship_now_line_total = (ship_now_qty * orig_line.unit_price).round_dp(2);
    let backorder_line_total = (backorder_qty * orig_line.unit_price).round_dp(2);
    let now_rfc3339 = Utc::now().to_rfc3339();

    updated.lines[line_idx].qty_ordered = ship_now_qty;

    let mut child_backorder_order: Option<SalesOrderRecord> = None;
    let mut new_schedule_line_no: Option<u32> = None;
    let mut parent_transitioned_to_shipped = false;

    if req.split_to_new_order {
        let child_id = db.with_reader(|conn| {
            for n in 1u32..=9999 {
                let candidate = format!("{}-BO{n}", updated.id);
                if MasterStore::get::<SalesOrderRecord>(conn, &candidate)?.is_none() {
                    return Ok(candidate);
                }
            }
            Err(ErpError::Validation(format!(
                "exhausted backorder suffixes for sales order '{}'",
                updated.id
            )))
        })?;

        let mut child_line = orig_line.clone();
        child_line.line_no = 1;
        child_line.qty_ordered = backorder_qty;
        child_line.qty_shipped = Decimal::ZERO;
        child_line.requested_date = backorder_requested_date.or(orig_line.requested_date);
        {
            let cfg_map = ensure_line_config_object(&mut child_line);
            cfg_map.insert("parent_order_id".to_string(), json!(&updated.id));
            cfg_map.insert("split_from_line_no".to_string(), json!(req.line_no));
            cfg_map.insert("is_backorder_split".to_string(), json!(true));
            if let Some(d) = backorder_requested_date {
                cfg_map.insert("backorder_requested_date".to_string(), json!(d.to_string()));
            }
            if let Some(ref n) = notes_clean {
                cfg_map.insert("split_notes".to_string(), json!(n));
            }
            cfg_map.insert("split_at".to_string(), json!(&now_rfc3339));
            cfg_map.insert("split_by".to_string(), json!(&caller.actor.id));
        }

        let child_status = if updated.status == SalesOrderStatus::Draft {
            SalesOrderStatus::Draft
        } else {
            SalesOrderStatus::Confirmed
        };
        let mut child_so = SalesOrderRecord {
            id: child_id,
            company: updated.company.clone(),
            plant_id: updated.plant_id.clone(),
            customer_id: updated.customer_id.clone(),
            customer_po: updated.customer_po.clone(),
            order_date: updated.order_date,
            requested_date: backorder_requested_date.or(updated.requested_date),
            currency: updated.currency,
            payment_terms_days: updated.payment_terms_days,
            bill_to: updated.bill_to.clone(),
            ship_to: updated.ship_to.clone(),
            status: child_status,
            lines: vec![child_line],
            delivery_block: updated.delivery_block.clone(),
            billing_block: updated.billing_block.clone(),
            credit_status: updated.credit_status.clone(),
            partners: updated.partners.clone(),
            notes: Vec::new(),
        };

        let parent_fully_shipped = matches!(
            updated.status,
            SalesOrderStatus::PartiallyShipped
                | SalesOrderStatus::Confirmed
                | SalesOrderStatus::InProduction
        ) && !updated.lines.is_empty()
            && updated
                .lines
                .iter()
                .all(|l| l.qty_shipped > Decimal::ZERO && l.qty_shipped >= l.qty_ordered);
        if parent_fully_shipped {
            updated.status = SalesOrderStatus::Shipped;
            parent_transitioned_to_shipped = true;
        }

        let extra_note = notes_clean
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        let shipped_note = if parent_fully_shipped {
            ". The original order is fully shipped"
        } else {
            ""
        };
        append_so_audit_note(
            db,
            &company,
            &mut child_so,
            caller,
            "Sales",
            format!(
                "Backorder created from parent order {} line {} ({} {} of {}){}",
                updated.id,
                req.line_no,
                backorder_qty,
                orig_line.unit,
                orig_line.item_id.as_str(),
                extra_note
            ),
        )?;
        append_so_audit_note(
            db,
            &company,
            &mut updated,
            caller,
            "Sales",
            format!(
                "Split line {} ({}). Kept {} {} on this order and moved {} {} to backorder {}{}{}",
                req.line_no,
                orig_line.item_id.as_str(),
                ship_now_qty,
                orig_line.unit,
                backorder_qty,
                orig_line.unit,
                child_so.id,
                extra_note,
                shipped_note
            ),
        )?;

        db.with_writer_tx(|tx| {
            MasterStore::update(tx, &updated, stored.version)?;
            MasterStore::create(tx, &child_so)?;
            Ok(())
        })?;
        child_backorder_order = Some(child_so);
    } else {
        let next_line_no = updated.lines.iter().map(|l| l.line_no).max().unwrap_or(0) + 1;
        let mut backorder_line = orig_line.clone();
        backorder_line.line_no = next_line_no;
        backorder_line.qty_ordered = backorder_qty;
        backorder_line.qty_shipped = Decimal::ZERO;
        backorder_line.requested_date = backorder_requested_date.or(orig_line.requested_date);
        {
            let cfg_map = ensure_line_config_object(&mut backorder_line);
            cfg_map.insert("split_from_line_no".to_string(), json!(req.line_no));
            cfg_map.insert("is_backorder_split".to_string(), json!(true));
            if let Some(d) = backorder_requested_date {
                cfg_map.insert("backorder_requested_date".to_string(), json!(d.to_string()));
            }
            if let Some(ref n) = notes_clean {
                cfg_map.insert("split_notes".to_string(), json!(n));
            }
            cfg_map.insert("split_at".to_string(), json!(&now_rfc3339));
            cfg_map.insert("split_by".to_string(), json!(&caller.actor.id));
        }
        updated.lines.push(backorder_line);
        new_schedule_line_no = Some(next_line_no);

        let extra_note = notes_clean
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        append_so_audit_note(
            db,
            &company,
            &mut updated,
            caller,
            "Sales",
            format!(
                "Split line {} ({}). Kept {} {} on this line and moved {} {} to line {}{}",
                req.line_no,
                orig_line.item_id.as_str(),
                ship_now_qty,
                orig_line.unit,
                backorder_qty,
                orig_line.unit,
                next_line_no,
                extra_note
            ),
        )?;

        db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;
    }

    sync_sales_order_lines_to_event_store(db, &company, &updated, &caller.actor.id)?;

    let order_subtotal = sales_order_total_value(&updated).round_dp(2);
    let child_subtotal = child_backorder_order
        .as_ref()
        .map(|c| sales_order_total_value(c).round_dp(2));

    let split_summary = json!({
        "parent_order_id": &updated.id,
        "parent_status": updated.status.as_str(),
        "parent_status_transitioned_to_shipped": parent_transitioned_to_shipped,
        "source_line_no": req.line_no,
        "backorder_line_no": new_schedule_line_no,
        "child_backorder_order_id": child_backorder_order.as_ref().map(|c| c.id.as_str()),
        "item_id": orig_line.item_id.as_str(),
        "original_qty": orig_line.qty_ordered.normalize().to_string(),
        "ship_now_qty": ship_now_qty.to_string(),
        "backorder_qty": backorder_qty.to_string(),
        "ship_now_line_total": ship_now_line_total.to_string(),
        "backorder_line_total": backorder_line_total.to_string(),
        "order_subtotal": order_subtotal.to_string(),
        "order_total": order_subtotal.to_string(),
        "child_order_total": child_subtotal.map(|d| d.to_string()),
        "backorder_requested_date": backorder_requested_date.map(|d| d.to_string()),
        "split_to_new_order": req.split_to_new_order,
        "notes": &notes_clean,
    });

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_split",
        split_summary.clone(),
    );
    db.append(&[ev])?;

    let diagnostics =
        evaluate_sales_order_diagnostics_with_members(db, company.as_str(), &updated, members)?;

    Ok(SplitLineOutcome {
        payload: json!({
            "sales_order": &updated,
            "order": &updated,
            "child_backorder_order": &child_backorder_order,
            "split_summary": split_summary,
            "diagnostics": &diagnostics,
        }),
        events: vec![json!({
            "kind": "so.line_split",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": req.line_no,
            "ship_now_qty": ship_now_qty.to_string(),
            "backorder_qty": backorder_qty.to_string(),
            "child_backorder_order_id": child_backorder_order.as_ref().map(|c| c.id.as_str()),
            "backorder_line_no": new_schedule_line_no,
            "actor": &caller.actor.id,
        })],
    })
}

/// Replaces a sales order line's part with a validated catalog substitute item, clears stale
/// configured variant metadata, records swap provenance, and returns refreshed diagnostics.
pub fn swap_sales_order_line_sku(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    line_no: u32,
    req: SwapSalesOrderLineSkuRequest,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<SwapSkuOutcome> {
    ensure_human_actor(caller, "swap sales order line SKUs")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_any_permission(caller.actor, PERMS_ORDER_RESCUE_WRITE, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_any_permission(
        caller.actor,
        PERMS_ORDER_RESCUE_WRITE,
        &company,
        Some(&stored.data.plant_id),
    )?;
    ensure_sales_order_editable(&stored.data, "swap line SKUs")?;
    stored.data.check_service_change(line_no)?;

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == line_no)
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "line {line_no} not found on sales order '{}'",
                updated.id
            ))
        })?;
    if updated.lines[line_idx].qty_shipped > Decimal::ZERO {
        return Err(WorkbenchError::Validation(format!(
            "Cannot swap SKU on line {line_no} of sales order '{}' because {} {} has already shipped. Split off the remaining unshipped quantity onto a new line or backorder first before swapping the SKU.",
            updated.id,
            updated.lines[line_idx].qty_shipped.normalize(),
            updated.lines[line_idx].unit
        )));
    }

    let sub_raw = req.substitute_item_id.trim();
    if sub_raw.is_empty() {
        return Err(WorkbenchError::Validation(
            "substitute_item_id must not be empty".into(),
        ));
    }
    if let Some(p) = req.unit_price
        && p <= Decimal::ZERO
    {
        return Err(WorkbenchError::Validation(
            "unit_price must be greater than zero".into(),
        ));
    }

    let sub_stored = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            if let Some(s) = MasterStore::get::<ItemRecord>(conn, sub_raw)?
                && s.data.company == company
            {
                return Ok(Some(s));
            }
            MasterStore::get_by_code::<ItemRecord>(conn, company.as_str(), sub_raw)
        })?
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "substitute item '{sub_raw}' not found in item catalog for company '{}'",
                company.as_str()
            ))
        })?;
    let sub_status = sub_stored.status.trim().to_ascii_lowercase();
    if matches!(
        sub_status.as_str(),
        "archived" | "inactive" | "blocked" | "hold" | "discontinued"
    ) {
        return Err(WorkbenchError::Validation(format!(
            "substitute item '{}' has status '{}' and cannot be assigned to sales order '{}'",
            sub_stored.data.id.as_str(),
            sub_stored.status,
            updated.id
        )));
    }
    let line_plant = effective_line_plant(&updated, &updated.lines[line_idx]);
    let plant_mmsta = sub_stored
        .data
        .plant_mrp
        .get(line_plant.as_str())
        .and_then(|m| m.material_status.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let global_mmsta = sub_stored
        .data
        .material_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(mmsta) = plant_mmsta.or(global_mmsta)
        && is_blocking_material_status(mmsta)
    {
        return Err(WorkbenchError::Validation(format!(
            "substitute item '{}' is sales-blocked (material status '{mmsta}' at plant '{}')",
            sub_stored.data.id.as_str(),
            line_plant.as_str()
        )));
    }
    let sub_item = sub_stored.data;

    let reason_clean = normalize_opt_text(req.reason);
    let now_rfc3339 = Utc::now().to_rfc3339();
    let swapped_from = updated.lines[line_idx].item_id.as_str().to_string();
    let swapped_to = sub_item.id.as_str().to_string();

    {
        let line = &mut updated.lines[line_idx];
        let prev_sku = line.configured_sku.clone();
        line.item_id = sub_item.id.clone();
        line.unit = sub_item.base_unit;
        line.description = normalize_opt_text(req.description)
            .or_else(|| {
                let n = sub_item.name.trim();
                (!n.is_empty()).then(|| n.to_string())
            })
            .unwrap_or_else(|| swapped_to.clone());
        line.unit_price = match req.unit_price {
            Some(p) => p.round_dp(2),
            None if sub_item.default_sell_price > Decimal::ZERO => {
                sub_item.default_sell_price.round_dp(2)
            }
            None => line.unit_price,
        };
        line.configured_sku = None;
        line.is_configured_mto = false;
        line.configured_bom_json = None;
        line.configured_routing_json = None;
        line.configured_file_id = None;

        let cfg_map = ensure_line_config_object(line);
        for stale_key in [
            "fit_status",
            "status",
            "clashes",
            "clash_count",
            "interference_count",
            "violations",
            "geometry_violations",
            "constraint_violations",
            "fit_results",
        ] {
            cfg_map.remove(stale_key);
        }
        cfg_map.insert("previous_item_id".to_string(), json!(&swapped_from));
        if let Some(sku) = prev_sku {
            cfg_map.insert("previous_configured_sku".to_string(), json!(sku));
        }
        if let Some(ref r) = reason_clean {
            cfg_map.insert("reason".to_string(), json!(r));
            cfg_map.insert("swap_reason".to_string(), json!(r));
        }
        cfg_map.insert("swapped_at".to_string(), json!(&now_rfc3339));
        cfg_map.insert("swapped_by".to_string(), json!(&caller.actor.id));
    }

    let reason_suffix = reason_clean
        .as_deref()
        .map(|r| format!(" — {r}"))
        .unwrap_or_default();
    append_so_audit_note(
        db,
        &company,
        &mut updated,
        caller,
        "Sales",
        format!("Swapped line {line_no} SKU from {swapped_from} to {swapped_to}{reason_suffix}"),
    )?;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;
    sync_sales_order_lines_to_event_store(db, &company, &updated, &caller.actor.id)?;

    let new_unit_price = updated.lines[line_idx].unit_price;
    let new_line_total = (updated.lines[line_idx].qty_ordered * new_unit_price).round_dp(2);
    let order_total = sales_order_total_value(&updated).round_dp(2);

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_sku_swapped",
        json!({
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "swapped_from": &swapped_from,
            "swapped_to": &swapped_to,
            "unit_price": new_unit_price.to_string(),
            "line_total": new_line_total.to_string(),
            "order_total": order_total.to_string(),
            "reason": &reason_clean,
        }),
    );
    db.append(&[ev])?;

    let diagnostics =
        evaluate_sales_order_diagnostics_with_members(db, company.as_str(), &updated, members)?;

    Ok(SwapSkuOutcome {
        payload: json!({
            "sales_order": &updated,
            "order": &updated,
            "line_no": line_no,
            "swapped_from": &swapped_from,
            "swapped_to": &swapped_to,
            "line_total": new_line_total.to_string(),
            "order_total": order_total.to_string(),
            "diagnostics": &diagnostics,
        }),
        events: vec![json!({
            "kind": "so.line_sku_swapped",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "swapped_from": swapped_from,
            "swapped_to": swapped_to,
            "actor": &caller.actor.id,
        })],
    })
}

/// Overrides the fulfillment plant on a single sales order line and evaluates live `StockLedger`
/// availability at the target plant.
pub fn override_sales_order_line_plant(
    db: &TenantDb,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    line_no: u32,
    req: OverrideSalesOrderLinePlantRequest,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<PlantOverrideOutcome> {
    ensure_human_actor(caller, "override sales order line fulfillment plant")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_any_permission(caller.actor, PERMS_ORDER_RESCUE_WRITE, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_any_permission(
        caller.actor,
        PERMS_ORDER_RESCUE_WRITE,
        &company,
        Some(&stored.data.plant_id),
    )?;
    ensure_sales_order_editable(&stored.data, "override line fulfillment plant")?;
    stored.data.check_service_change(line_no)?;

    let target_plant_raw = req.fulfillment_plant_id.trim();
    if target_plant_raw.is_empty() {
        return Err(WorkbenchError::Validation(
            "fulfillment_plant_id must not be empty".into(),
        ));
    }

    let target_plant_rec = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            if let Some(s) = MasterStore::get::<PlantRecord>(conn, target_plant_raw)?
                && s.data.company == company
            {
                return Ok(Some(s.data));
            }
            if let Some(s) = MasterStore::get_by_code::<PlantRecord>(
                conn,
                company.as_str(),
                target_plant_raw,
            )? {
                return Ok(Some(s.data));
            }
            Ok(None)
        })?
        .ok_or_else(|| {
            WorkbenchError::Validation(format!(
                "fulfillment plant '{target_plant_raw}' does not exist in company '{}'",
                company.as_str()
            ))
        })?;

    check_any_permission(
        caller.actor,
        PERMS_ORDER_RESCUE_WRITE,
        &company,
        Some(&target_plant_rec.plant_id),
    )?;

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == line_no)
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "line {line_no} not found on sales order '{}'",
                updated.id
            ))
        })?;

    let line_qty_open = updated.lines[line_idx].qty_ordered - updated.lines[line_idx].qty_shipped;
    if line_qty_open <= Decimal::ZERO {
        return Err(WorkbenchError::Validation(format!(
            "Cannot override fulfillment plant on line {line_no} of sales order '{}' because the line is already fully shipped ({} of {} {} shipped).",
            updated.id,
            updated.lines[line_idx].qty_shipped.normalize(),
            updated.lines[line_idx].qty_ordered.normalize(),
            updated.lines[line_idx].unit
        )));
    }

    let reason_clean = normalize_opt_text(req.reason);
    let now_rfc3339 = Utc::now().to_rfc3339();
    let target_plant_id = target_plant_rec.plant_id.clone();
    let line_item_id = updated.lines[line_idx].item_id.clone();

    {
        let line = &mut updated.lines[line_idx];
        let cfg_map = ensure_line_config_object(line);
        cfg_map.insert(
            "fulfillment_plant_id".to_string(),
            json!(target_plant_id.as_str()),
        );
        if let Some(ref r) = reason_clean {
            cfg_map.insert("plant_override_reason".to_string(), json!(r));
        }
        cfg_map.insert("plant_overridden_at".to_string(), json!(&now_rfc3339));
        cfg_map.insert("plant_overridden_by".to_string(), json!(&caller.actor.id));
    }

    let reason_suffix = reason_clean
        .as_deref()
        .map(|r| format!(" — {r}"))
        .unwrap_or_default();
    append_so_audit_note(
        db,
        &company,
        &mut updated,
        caller,
        "Operations",
        format!(
            "Overrode fulfillment plant on line {line_no} ({}) to {}{}",
            line_item_id.as_str(),
            target_plant_id.as_str(),
            reason_suffix
        ),
    )?;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;
    sync_sales_order_lines_to_event_store(db, &company, &updated, &caller.actor.id)?;

    let ledger = StockLedger::project(db, &company)?;
    let sum = ledger.summary_filtered(&line_item_id, Some(&target_plant_id), None);
    let available_at_plant = sum.available.max(Decimal::ZERO).normalize();
    let shortage_at_plant = (line_qty_open - available_at_plant)
        .max(Decimal::ZERO)
        .normalize();

    let plant_atp = json!({
        "plant_id": target_plant_id.as_str(),
        "plant_name": &target_plant_rec.name,
        "part_id": line_item_id.as_str(),
        "qty_open": line_qty_open.normalize().to_string(),
        "on_hand_at_plant": sum.total_on_hand.normalize().to_string(),
        "unrestricted_at_plant": sum.unrestricted.normalize().to_string(),
        "available_at_plant": available_at_plant.to_string(),
        "shortage_at_plant": shortage_at_plant.to_string(),
        "in_stock": shortage_at_plant <= Decimal::ZERO,
    });

    let ev = EventEnvelope::new(
        company.clone(),
        Some(target_plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_plant_overridden",
        json!({
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "part_id": line_item_id.as_str(),
            "fulfillment_plant_id": target_plant_id.as_str(),
            "available_at_plant": available_at_plant.to_string(),
            "shortage_at_plant": shortage_at_plant.to_string(),
            "reason": &reason_clean,
        }),
    );
    db.append(&[ev])?;

    let diagnostics =
        evaluate_sales_order_diagnostics_with_members(db, company.as_str(), &updated, members)?;

    Ok(PlantOverrideOutcome {
        payload: json!({
            "sales_order": &updated,
            "order": &updated,
            "line_no": line_no,
            "fulfillment_plant_id": target_plant_id.as_str(),
            "plant_atp": plant_atp,
            "diagnostics": &diagnostics,
        }),
        events: vec![json!({
            "kind": "so.line_plant_overridden",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "fulfillment_plant_id": target_plant_id.as_str(),
            "actor": &caller.actor.id,
        })],
    })
}

fn infer_family_id_for_line(
    requested: Option<String>,
    line: &SalesOrderLineRecord,
    catalog: &DynamicFamilyCatalog,
) -> Option<String> {
    if let Some(explicit) = normalize_opt_text(requested) {
        return Some(explicit);
    }
    if let Some(cfg) = line.configuration_json.as_ref()
        && let Some(fid) = cfg
            .get("family_id")
            .or_else(|| cfg.get("family_code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(fid.to_string());
    }

    let mut family_codes: Vec<String> = catalog
        .list_families()
        .into_iter()
        .map(|s| s.family_code)
        .collect();
    family_codes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    for candidate in [line.configured_sku.as_deref(), Some(line.item_id.as_str())]
        .into_iter()
        .flatten()
    {
        let upper = candidate.trim().to_ascii_uppercase();
        if upper.is_empty() {
            continue;
        }
        for code in &family_codes {
            let code_upper = code.to_ascii_uppercase();
            if upper == code_upper
                || upper.starts_with(&format!("{code_upper}-"))
                || upper.starts_with(&format!("{code_upper}_"))
            {
                return Some(code.clone());
            }
        }
    }
    None
}

/// Re-runs the 3D variant configurator solver, pricing, clearance checks, and component ATP in
/// place on an existing sales order line, rejecting constraint-violating selections without
/// mutating the order.
#[allow(clippy::too_many_arguments)]
pub fn reconfigure_sales_order_line(
    db: &TenantDb,
    tenant: &str,
    tenant_dir: &Path,
    caller: &WorkbenchCaller<'_>,
    so_id: &str,
    line_no: u32,
    req: ReconfigureSalesOrderLineRequest,
    members: Vec<WorkbenchMember>,
) -> WorkbenchResult<ReconfigureLineOutcome> {
    ensure_human_actor(caller, "reconfigure sales order lines")?;
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    check_any_permission(caller.actor, PERMS_RECONFIGURE_WRITE, &company, None)?;

    let stored = load_sales_order_for_company(db, &company, so_id)?;
    check_any_permission(
        caller.actor,
        PERMS_RECONFIGURE_WRITE,
        &company,
        Some(&stored.data.plant_id),
    )?;
    ensure_sales_order_editable(&stored.data, "reconfigure a line")?;
    stored.data.check_service_change(line_no)?;

    let mut updated = stored.data;
    let line_idx = updated
        .lines
        .iter()
        .position(|l| l.line_no == line_no)
        .ok_or_else(|| {
            WorkbenchError::NotFound(format!(
                "line {line_no} not found on sales order '{}'",
                updated.id
            ))
        })?;
    if updated.lines[line_idx].qty_shipped > Decimal::ZERO {
        return Err(WorkbenchError::Validation(format!(
            "Cannot reconfigure line {line_no} of sales order '{}' because {} {} has already shipped. Split off the remaining unshipped quantity onto a new line or backorder first before reconfiguring the variant.",
            updated.id,
            updated.lines[line_idx].qty_shipped.normalize(),
            updated.lines[line_idx].unit
        )));
    }

    if let Some(q) = req.qty
        && q <= Decimal::ZERO
    {
        return Err(WorkbenchError::Validation(
            "qty must be greater than zero".into(),
        ));
    }

    let requested_plant_override = match normalize_opt_text(req.plant_id) {
        None => None,
        Some(raw_p) => {
            let plant_rec = db
                .with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    if let Some(s) = MasterStore::get::<PlantRecord>(conn, &raw_p)?
                        && s.data.company == company
                    {
                        return Ok(Some(s.data));
                    }
                    if let Some(s) =
                        MasterStore::get_by_code::<PlantRecord>(conn, company.as_str(), &raw_p)?
                    {
                        return Ok(Some(s.data));
                    }
                    Ok(None)
                })?
                .ok_or_else(|| {
                    WorkbenchError::Validation(format!(
                        "fulfillment plant '{raw_p}' does not exist in company '{}'",
                        company.as_str()
                    ))
                })?;
            check_any_permission(
                caller.actor,
                PERMS_RECONFIGURE_WRITE,
                &company,
                Some(&plant_rec.plant_id),
            )?;
            Some(plant_rec.plant_id.as_str().to_string())
        }
    };

    let (catalog, custom_map) = build_family_catalog_for_company(db, &company)?;
    let resolved_family_id =
        infer_family_id_for_line(req.family_id, &updated.lines[line_idx], &catalog).ok_or_else(
            || {
                WorkbenchError::Validation(
                    "could not determine product family for this line; specify family_id explicitly"
                        .into(),
                )
            },
        )?;
    let (canonical_code, model) = resolve_model_from_catalog(&catalog, &resolved_family_id)?;

    let mut merged_selections = req.options.unwrap_or_default();
    merged_selections.extend(req.selections);

    let effective_qty = req.qty.unwrap_or(updated.lines[line_idx].qty_ordered);
    let customer_id_str = updated.customer_id.as_str().to_string();
    let customer_opt = load_customer_for_order(db, &company, &updated.customer_id)?;
    let customer_name = customer_opt.as_ref().map(|c| c.name.clone());

    let had_clash_before = updated.lines[line_idx]
        .configuration_json
        .as_ref()
        .and_then(configured_variant_clash_reason)
        .is_some();

    let outcome = match execute_live_configuration(
        tenant_dir,
        tenant,
        db,
        &company,
        caller,
        &catalog,
        &custom_map,
        &canonical_code,
        &model,
        &merged_selections,
        effective_qty,
        customer_opt.as_ref(),
        Some(customer_id_str.as_str()),
    )? {
        Ok(res) => res,
        Err(ConfiguratorError::ConstraintConflict(conflicts)) => {
            let violations_json: Vec<Value> = conflicts
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            let message = conflicts
                .iter()
                .map(|c| c.explanation.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            return Err(WorkbenchError::ValidationWithDetails {
                message: if message.trim().is_empty() {
                    "Configuration rules do not allow this combination of options.".to_string()
                } else {
                    message
                },
                details: json!({
                    "family_id": &canonical_code,
                    "status": "invalid_constraints",
                    "violations": violations_json,
                    "constraint_violations": conflicts,
                }),
            });
        }
        Err(other) => {
            let msg = other.to_string();
            return Err(WorkbenchError::ValidationWithDetails {
                message: msg.clone(),
                details: json!({
                    "family_id": &canonical_code,
                    "status": "invalid_constraints",
                    "violations": vec![json!({ "rule_id": "DOMAIN", "explanation": msg })],
                }),
            });
        }
    };

    let has_clash_after = outcome.status != "verified" || !outcome.geometry_violations.is_empty();
    let clash_resolved = had_clash_before && !has_clash_after;
    let reason_clean = normalize_opt_text(req.reason);
    let now_rfc3339 = Utc::now().to_rfc3339();

    let prior_cfg = updated.lines[line_idx].configuration_json.clone();
    let plant_was_overridden = requested_plant_override.is_some();
    let effective_plant_override = requested_plant_override.or_else(|| {
        prior_cfg
            .as_ref()
            .and_then(|v| v.get("fulfillment_plant_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });

    let mut cfg_obj = serde_json::Map::new();
    cfg_obj.insert("family_id".to_string(), json!(&outcome.family_code));
    cfg_obj.insert("configured_sku".to_string(), json!(&outcome.configured_sku));
    cfg_obj.insert("status".to_string(), json!(outcome.status));
    cfg_obj.insert("fit_status".to_string(), json!(outcome.status));
    cfg_obj.insert(
        "clashes".to_string(),
        json!(outcome.geometry_violations.len()),
    );
    cfg_obj.insert("selections".to_string(), json!(&outcome.solved.values));
    cfg_obj.insert("fit_results".to_string(), json!(&outcome.fit_results));
    cfg_obj.insert("violations".to_string(), json!(&outcome.violations_json));
    cfg_obj.insert(
        "geometry_violations".to_string(),
        json!(&outcome.geometry_violations),
    );
    cfg_obj.insert("reconfigured_at".to_string(), json!(&now_rfc3339));
    cfg_obj.insert("reconfigured_by".to_string(), json!(&caller.actor.id));
    if let Some(ref r) = reason_clean {
        cfg_obj.insert("reconfigure_reason".to_string(), json!(r));
    }
    if let Some(ref pid) = effective_plant_override {
        cfg_obj.insert("fulfillment_plant_id".to_string(), json!(pid));
    }
    if let Some(prev_obj) = prior_cfg.as_ref().and_then(Value::as_object) {
        if !plant_was_overridden {
            for plant_key in [
                "plant_override_reason",
                "plant_overridden_at",
                "plant_overridden_by",
            ] {
                if let Some(val) = prev_obj.get(plant_key) {
                    cfg_obj.insert(plant_key.to_string(), val.clone());
                }
            }
        }
        for preserve_key in [
            "backorder_requested_date",
            "split_from_line_no",
            "parent_order_id",
            "is_backorder_split",
        ] {
            if let Some(val) = prev_obj.get(preserve_key) {
                cfg_obj.insert(preserve_key.to_string(), val.clone());
            }
        }
    }

    let effective_file_id = outcome
        .cad_file_id
        .clone()
        .or_else(|| outcome.file_id.clone());

    {
        let line = &mut updated.lines[line_idx];
        if line.configured_sku.as_deref() == Some(line.item_id.as_str()) {
            line.item_id = PartId::new(&outcome.configured_sku);
        }
        line.is_configured_mto = true;
        line.description = outcome.description.clone();
        line.configured_sku = Some(outcome.configured_sku.clone());
        line.unit_price = outcome.unit_price.round_dp(2);
        if let Some(new_qty) = req.qty {
            line.qty_ordered = new_qty.normalize();
        }
        line.configuration_json = Some(Value::Object(cfg_obj));
        line.configured_bom_json = serde_json::to_value(&outcome.bom).ok();
        line.configured_routing_json = serde_json::to_value(&outcome.routing).ok();
        line.configured_file_id = effective_file_id.clone();
    }

    let reason_suffix = reason_clean
        .as_deref()
        .map(|r| format!(" — {r}"))
        .unwrap_or_default();
    let status_phrase = if clash_resolved {
        "3D geometry clash resolved"
    } else if !has_clash_after {
        "3D geometry verified"
    } else {
        "geometry interference still present"
    };
    append_so_audit_note(
        db,
        &company,
        &mut updated,
        caller,
        "Engineering",
        format!(
            "Reconfigured line {line_no} ({}) to {} ({status_phrase}){reason_suffix}",
            outcome.family_code, outcome.configured_sku
        ),
    )?;

    db.with_writer_tx(|tx| MasterStore::update(tx, &updated, stored.version))?;
    sync_sales_order_lines_to_event_store(db, &company, &updated, &caller.actor.id)?;

    let order_total = sales_order_total_value(&updated).round_dp(2);
    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        SALES_WORKBENCH_WRITER_ID,
        "so",
        &updated.id,
        "so.line_reconfigured",
        json!({
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "family_id": &outcome.family_code,
            "configured_sku": &outcome.configured_sku,
            "status": outcome.status,
            "clash_resolved": clash_resolved,
            "unit_price": outcome.unit_price.to_string(),
            "order_total": order_total.to_string(),
            "configured_file_id": &effective_file_id,
            "reason": &reason_clean,
        }),
    );
    db.append(&[ev])?;

    let diagnostics =
        evaluate_sales_order_diagnostics_with_members(db, company.as_str(), &updated, members)?;
    let config_resp = outcome.to_response_json(
        &company,
        effective_qty,
        &Some(customer_id_str),
        &customer_name,
    );

    Ok(ReconfigureLineOutcome {
        payload: json!({
            "sales_order": &updated,
            "order": &updated,
            "line_no": line_no,
            "order_total": order_total.to_string(),
            "configuration": config_resp,
            "component_atp": &outcome.component_atp,
            "clash_resolved": clash_resolved,
            "fit_verified": !has_clash_after,
            "diagnostics": &diagnostics,
        }),
        events: vec![json!({
            "kind": "so.line_reconfigured",
            "company": company.as_str(),
            "sales_order_id": &updated.id,
            "line_no": line_no,
            "family_id": &outcome.family_code,
            "configured_sku": &outcome.configured_sku,
            "status": outcome.status,
            "clash_resolved": clash_resolved,
            "actor": &caller.actor.id,
        })],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, Currency, Role, Unit};
    use bomcad_master::{CustomerRecord, ItemKind};

    #[test]
    fn split_sales_order_line_child_backorder_inherits_parent_holds() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-HOLD",
            "company": "US01",
            "code": "HOLD",
            "name": "Northstar Heavy Equipment",
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            },
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-HOLD-01",
            "company": "US01",
            "sku": "PART-HOLD-01",
            "name": "Proportional Control Valve",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "250.00"
        }))
        .expect("item");
        let parent: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-RESCUE-HOLD-1",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-HOLD",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::Confirmed,
            "delivery_block": "engineering_hold",
            "billing_block": "pricing_hold",
            "credit_status": "blocked",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-HOLD-01",
                "description": "Proportional Control Valve",
                "qty_ordered": "30",
                "unit": Unit::Ea,
                "unit_price": "250.00"
            }]
        }))
        .expect("parent order");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &parent)?;
            Ok(())
        })
        .expect("seed records");

        let actor = Actor {
            id: "user-shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };
        let caller = WorkbenchCaller {
            actor: &actor,
            display_name: "Shari Sales",
            is_agent: false,
        };
        let req = SplitSalesOrderLineRequest {
            company: Some("US01".to_string()),
            line_no: 1,
            ship_now_qty: Decimal::from(14),
            backorder_requested_date: Some("2026-07-05".to_string()),
            split_to_new_order: true,
            notes: Some("Move remaining quantity to backorder".to_string()),
        };

        let outcome = split_sales_order_line(&db, &caller, "SO-RESCUE-HOLD-1", req, Vec::new())
            .expect("split into child backorder");

        assert_eq!(
            outcome.payload["child_backorder_order"]["id"],
            "SO-RESCUE-HOLD-1-BO1"
        );
        assert_eq!(
            outcome.payload["child_backorder_order"]["delivery_block"],
            "engineering_hold"
        );
        assert_eq!(
            outcome.payload["child_backorder_order"]["billing_block"],
            "pricing_hold"
        );
        assert_eq!(
            outcome.payload["child_backorder_order"]["credit_status"],
            "blocked"
        );

        let persisted = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-RESCUE-HOLD-1-BO1"))
            .expect("read child backorder")
            .expect("child backorder exists");
        assert_eq!(
            persisted.data.delivery_block.as_deref(),
            Some("engineering_hold")
        );
        assert_eq!(
            persisted.data.billing_block.as_deref(),
            Some("pricing_hold")
        );
        assert_eq!(persisted.data.credit_status.as_deref(), Some("blocked"));
        assert_eq!(persisted.data.lines[0].qty_ordered, Decimal::from(16));
    }

    #[test]
    fn swap_sku_and_reconfigure_reject_partially_shipped_lines_and_terminal_orders() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let tmp_dir = tempfile::tempdir().expect("temp tenant dir");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-GUARD",
            "company": "US01",
            "code": "GUARD",
            "name": "Northstar Heavy Equipment",
            "billing_address": {
                "street": "500 Commerce Dr",
                "city": "Green Bay",
                "state": "WI",
                "postal_code": "54301",
                "country_iso2": "US"
            },
            "shipping_address": {
                "street": "880 Assembly Way",
                "city": "Appleton",
                "state": "WI",
                "postal_code": "54911",
                "country_iso2": "US"
            }
        }))
        .expect("customer");
        let plant_p100: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Milwaukee Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "US-STD"
        }))
        .expect("p100");
        let plant_p200: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P200",
            "company": "US01",
            "name": "Detroit Overflow Plant",
            "country_iso2": "US",
            "timezone": "America/Detroit",
            "calendar_code": "US-STD"
        }))
        .expect("p200");
        let item_orig: ItemRecord = serde_json::from_value(json!({
            "id": "PART-ORIG",
            "company": "US01",
            "sku": "PART-ORIG",
            "name": "Standard Actuator",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "100.00",
            "default_sell_price": "250.00"
        }))
        .expect("item_orig");
        let item_sub: ItemRecord = serde_json::from_value(json!({
            "id": "PART-SUB",
            "company": "US01",
            "sku": "PART-SUB",
            "name": "Heavy-Duty Substitute Actuator",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "110.00",
            "default_sell_price": "265.00"
        }))
        .expect("item_sub");
        let partial_so: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-PARTIAL-GUARD",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-GUARD",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::PartiallyShipped,
            "lines": [
                {
                    "line_no": 1,
                    "item_id": "PART-ORIG",
                    "description": "Standard Actuator",
                    "qty_ordered": "10",
                    "qty_shipped": "4",
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                },
                {
                    "line_no": 2,
                    "item_id": "PART-ORIG",
                    "description": "Standard Actuator",
                    "qty_ordered": "5",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                }
            ]
        }))
        .expect("partial order");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &plant_p100)?;
            MasterStore::create(tx, &plant_p200)?;
            MasterStore::create(tx, &item_orig)?;
            MasterStore::create(tx, &item_sub)?;
            MasterStore::create(tx, &partial_so)?;
            Ok(())
        })
        .expect("seed partial order");

        let actor = Actor {
            id: "user-shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };
        let caller = WorkbenchCaller {
            actor: &actor,
            display_name: "Shari Sales",
            is_agent: false,
        };

        let swap_err = swap_sales_order_line_sku(
            &db,
            &caller,
            "SO-PARTIAL-GUARD",
            1,
            SwapSalesOrderLineSkuRequest {
                company: Some("US01".to_string()),
                substitute_item_id: "PART-SUB".to_string(),
                unit_price: None,
                description: None,
                reason: Some("Try swapping shipped line".to_string()),
            },
            Vec::new(),
        )
        .expect_err("partially shipped line cannot swap SKU");
        match swap_err {
            WorkbenchError::Validation(msg) => {
                assert!(msg.contains("already shipped"), "{msg}");
                assert!(msg.contains("Split off"), "{msg}");
            }
            other => panic!("expected Validation error, got {other:?}"),
        }

        let reconf_err = reconfigure_sales_order_line(
            &db,
            "test-tenant",
            tmp_dir.path(),
            &caller,
            "SO-PARTIAL-GUARD",
            1,
            ReconfigureSalesOrderLineRequest {
                company: Some("US01".to_string()),
                family_id: Some("VT-MCR".to_string()),
                selections: BTreeMap::new(),
                options: None,
                qty: None,
                plant_id: None,
                reason: Some("Try reconfiguring shipped line".to_string()),
            },
            Vec::new(),
        )
        .expect_err("partially shipped line cannot reconfigure");
        match reconf_err {
            WorkbenchError::Validation(msg) => {
                assert!(msg.contains("already shipped"), "{msg}");
                assert!(msg.contains("Split off"), "{msg}");
            }
            other => panic!("expected Validation error, got {other:?}"),
        }

        // Plant override remains allowed on partially shipped orders for unshipped remainder.
        let plant_ok = override_sales_order_line_plant(
            &db,
            &caller,
            "SO-PARTIAL-GUARD",
            1,
            OverrideSalesOrderLinePlantRequest {
                company: Some("US01".to_string()),
                fulfillment_plant_id: "P200".to_string(),
                reason: Some("Ship remaining 6 units from P200".to_string()),
            },
            Vec::new(),
        )
        .expect("plant override succeeds on partially shipped line");
        assert_eq!(plant_ok.payload["fulfillment_plant_id"], "P200");

        // Unshipped line 2 on the same partially shipped order can still swap SKU.
        let swap_l2 = swap_sales_order_line_sku(
            &db,
            &caller,
            "SO-PARTIAL-GUARD",
            2,
            SwapSalesOrderLineSkuRequest {
                company: Some("US01".to_string()),
                substitute_item_id: "PART-SUB".to_string(),
                unit_price: None,
                description: None,
                reason: Some("Substitute unshipped line".to_string()),
            },
            Vec::new(),
        )
        .expect("unshipped line swaps cleanly");
        assert_eq!(swap_l2.payload["swapped_to"], "PART-SUB");

        // All terminal statuses reject swap, plant override, and reconfigure.
        for status in [
            SalesOrderStatus::Cancelled,
            SalesOrderStatus::Closed,
            SalesOrderStatus::Shipped,
            SalesOrderStatus::Invoiced,
        ] {
            let so_id = format!("SO-TERM-{}", status.as_str());
            let term_so: SalesOrderRecord = serde_json::from_value(json!({
                "id": so_id,
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-GUARD",
                "order_date": "2026-06-10",
                "requested_date": "2026-06-25",
                "currency": Currency::USD,
                "status": status,
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-ORIG",
                    "description": "Standard Actuator",
                    "qty_ordered": "5",
                    "qty_shipped": "0",
                    "unit": Unit::Ea,
                    "unit_price": "250.00"
                }]
            }))
            .expect("terminal order");
            db.with_writer_tx(|tx| MasterStore::create(tx, &term_so))
                .expect("seed terminal order");

            let err_split = split_sales_order_line(
                &db,
                &caller,
                &so_id,
                SplitSalesOrderLineRequest {
                    company: Some("US01".to_string()),
                    line_no: 1,
                    ship_now_qty: Decimal::from(2),
                    backorder_requested_date: None,
                    split_to_new_order: false,
                    notes: None,
                },
                Vec::new(),
            )
            .expect_err("terminal order rejects split line");
            assert!(
                matches!(err_split, WorkbenchError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected split error for {status:?}: {err_split:?}"
            );

            let err_swap = swap_sales_order_line_sku(
                &db,
                &caller,
                &so_id,
                1,
                SwapSalesOrderLineSkuRequest {
                    company: Some("US01".to_string()),
                    substitute_item_id: "PART-SUB".to_string(),
                    unit_price: None,
                    description: None,
                    reason: None,
                },
                Vec::new(),
            )
            .expect_err("terminal order rejects swap");
            assert!(
                matches!(err_swap, WorkbenchError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected swap error for {status:?}: {err_swap:?}"
            );

            let err_plant = override_sales_order_line_plant(
                &db,
                &caller,
                &so_id,
                1,
                OverrideSalesOrderLinePlantRequest {
                    company: Some("US01".to_string()),
                    fulfillment_plant_id: "P200".to_string(),
                    reason: None,
                },
                Vec::new(),
            )
            .expect_err("terminal order rejects plant override");
            assert!(
                matches!(err_plant, WorkbenchError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected plant error for {status:?}: {err_plant:?}"
            );

            let err_reconf = reconfigure_sales_order_line(
                &db,
                "test-tenant",
                tmp_dir.path(),
                &caller,
                &so_id,
                1,
                ReconfigureSalesOrderLineRequest {
                    company: Some("US01".to_string()),
                    family_id: Some("VT-MCR".to_string()),
                    selections: BTreeMap::new(),
                    options: None,
                    qty: None,
                    plant_id: None,
                    reason: None,
                },
                Vec::new(),
            )
            .expect_err("terminal order rejects reconfigure");
            assert!(
                matches!(err_reconf, WorkbenchError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected reconfigure error for {status:?}: {err_reconf:?}"
            );
        }
    }

    #[test]
    fn override_line_plant_rejects_fully_shipped_line_with_zero_open_qty() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-PLANT",
            "company": "US01",
            "code": "PLNT",
            "name": "Badger Hydraulics"
        }))
        .expect("customer");
        let p100: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Milwaukee Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "US-STD"
        }))
        .expect("p100");
        let p200: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P200",
            "company": "US01",
            "name": "Detroit Plant",
            "country_iso2": "US",
            "timezone": "America/Detroit",
            "calendar_code": "US-STD"
        }))
        .expect("p200");
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-PLANT-OPEN-GUARD",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-PLANT",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": SalesOrderStatus::PartiallyShipped,
            "lines": [
                {
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Manifold Block",
                    "qty_ordered": "10",
                    "qty_shipped": "10",
                    "unit": Unit::Ea,
                    "unit_price": "200.00"
                },
                {
                    "line_no": 2,
                    "item_id": "PART-B",
                    "description": "Seal Kit",
                    "qty_ordered": "5",
                    "qty_shipped": "2",
                    "unit": Unit::Ea,
                    "unit_price": "50.00"
                }
            ]
        }))
        .expect("order");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &p100)?;
            MasterStore::create(tx, &p200)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .expect("seed fixture");

        let actor = Actor {
            id: "user-shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: Vec::new(),
            allowed_plants: Vec::new(),
        };
        let caller = WorkbenchCaller {
            actor: &actor,
            display_name: "Shari Sales",
            is_agent: false,
        };

        let err = override_sales_order_line_plant(
            &db,
            &caller,
            "SO-PLANT-OPEN-GUARD",
            1,
            OverrideSalesOrderLinePlantRequest {
                company: Some("US01".to_string()),
                fulfillment_plant_id: "P200".to_string(),
                reason: Some("Reroute completed line".to_string()),
            },
            Vec::new(),
        )
        .expect_err("fully shipped line cannot override fulfillment plant");
        assert!(
            matches!(err, WorkbenchError::Validation(ref msg) if msg.contains("fully shipped")),
            "expected Validation error, got {err:?}"
        );

        let ok = override_sales_order_line_plant(
            &db,
            &caller,
            "SO-PLANT-OPEN-GUARD",
            2,
            OverrideSalesOrderLinePlantRequest {
                company: Some("US01".to_string()),
                fulfillment_plant_id: "P200".to_string(),
                reason: Some("Ship remaining 3 units from P200".to_string()),
            },
            Vec::new(),
        )
        .expect("partially open line can override fulfillment plant");
        assert_eq!(ok.payload["fulfillment_plant_id"], "P200");
    }

    #[test]
    fn fulfilled_orders_short_circuit_pre_shipment_blockers() {
        use crate::workbench::diagnostics::evaluate_sales_order_diagnostics;

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-HIST", "company": "US01", "code": "HIST", "name": "Historical Buyer",
            "credit_hold": true, "credit_limit": "1.00",
            "delivery_block": "credit_hold", "billing_block": "pricing_hold"
        }))
        .expect("customer");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &customer)?;
            Ok(())
        })
        .expect("seed customer");

        for (id, status, shipped) in [
            ("SO-HIST-SHIP", SalesOrderStatus::Shipped, "0"),
            ("SO-HIST-INV", SalesOrderStatus::Invoiced, "5"),
            ("SO-HIST-CLS", SalesOrderStatus::Closed, "5"),
            ("SO-HIST-ALL", SalesOrderStatus::PartiallyShipped, "5"),
        ] {
            let order: SalesOrderRecord = serde_json::from_value(json!({
                "id": id, "company": "US01", "plant_id": "US-01", "customer_id": "CUST-HIST",
                "order_date": "2026-06-01", "requested_date": "2026-06-15",
                "currency": Currency::USD, "status": status,
                "credit_status": "blocked", "delivery_block": "engineering_hold",
                "lines": [{"line_no": 1, "item_id": "PART-01", "description": "Valve",
                    "qty_ordered": "5", "qty_shipped": shipped, "unit": Unit::Ea, "unit_price": "100.00"}]
            }))
            .expect("order");
            let diag = evaluate_sales_order_diagnostics(&db, "US01", &order).expect("diag");
            assert!(
                diag.blockers.is_empty(),
                "{id} unexpected blockers: {:?}",
                diag.blockers
            );
            assert_eq!(diag.error_count, 0);
            assert!(!diag.customer.credit_hold);
            assert!(diag.customer.delivery_block.is_none());
            assert!(diag.customer.billing_block.is_none());
            assert_eq!(diag.line_availability.len(), 1);
            assert_eq!(diag.line_availability[0].shortfall, "0");
        }

        let open_order: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-HIST-OPEN", "company": "US01", "plant_id": "US-01", "customer_id": "CUST-HIST",
            "order_date": "2026-06-01", "requested_date": "2026-06-15",
            "currency": Currency::USD, "status": SalesOrderStatus::Confirmed,
            "lines": [{"line_no": 1, "item_id": "PART-01", "description": "Valve",
                "qty_ordered": "5", "qty_shipped": "0", "unit": Unit::Ea, "unit_price": "100.00"}]
        }))
        .expect("open order");
        let open_diag = evaluate_sales_order_diagnostics(&db, "US01", &open_order).expect("open");
        assert!(
            open_diag
                .blockers
                .iter()
                .any(|b| b.code == "CUSTOMER_CREDIT_HOLD")
        );
        assert!(open_diag.customer.credit_hold);
    }
}
