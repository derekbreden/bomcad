//! Sales order fulfillment execution: multi-plant shipment with diagnostic guards,
//! rescheduling, and cancellation.

mod schedule;

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    CompanyCode, EventEnvelope, EventFilter, EventStore, InMemoryEventStore, LotId, PartId, Permission, PlantId,
    SerialNo, StorageLocation,
};
use bomcad_ledger::inventory_service::{
    FlexDec, build_tenant_ledger_policy, enforce_write, enforce_write_any, parse_date_opt,
    resolve_company_code,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    MasterStore, SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus as MasterSalesOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::workbench::diagnostics::{SalesOrderBlocker, evaluate_sales_order_diagnostics};
use crate::{SalesOrder, SalesOrderStatus, ShipmentLineInput, ShipmentRequest, ship_sales_order};

use super::{
    PERMS_RESCHEDULE_SALES, PERMS_WRITE_OR_CANCEL_SALES, SalesOrdersCaller, SalesOrdersError,
    SalesOrdersOutcome, SalesOrdersResult, effective_so_line_plant, ensure_so_in_event_store,
    lookup_so_scope_readonly,
};

#[derive(Debug, Deserialize)]
pub struct ShipSalesOrderLineInput {
    #[serde(alias = "so_line_no")]
    pub line_no: u32,
    #[serde(alias = "quantity")]
    pub quantity_shipped: FlexDec,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub serial_nos: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ShipSalesOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub shipment_id: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub carrier: Option<String>,
    #[serde(default)]
    pub tracking_no: Option<String>,
    pub lines: Vec<ShipSalesOrderLineInput>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RescheduleSalesOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub requested_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    pub expected_version: Option<u64>,
    pub staff_note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CancelSalesOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Posts a `601` Goods Issue + COGS shipment against a Sales Order, honoring per-line
/// fulfillment plants, auto-selecting stocked storage locations, running unified diagnostic
/// guards, validating multi-plant shipments atomically, and syncing `MasterStore`.
pub fn ship_order(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    so_id: &str,
    req: ShipSalesOrderRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    if caller.is_agent || !caller.actor.has_permission(Permission::PostStock) {
        return Err(SalesOrdersError::Forbidden(
            "Shipping a sales order requires human PostStock permission".into(),
        ));
    }
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let (scope_company, scope_plant, scope_master_opt) =
        lookup_so_scope_readonly(db, &company, so_id)?;
    if req.lines.is_empty() {
        enforce_write(lc, &scope_company, scope_plant.as_ref(), Permission::PostStock)?;
    } else {
        let mut checked_plants: BTreeSet<PlantId> = BTreeSet::new();
        for l in &req.lines {
            let Some(ref fallback) = scope_plant else {
                enforce_write(lc, &scope_company, None, Permission::PostStock)?;
                break;
            };
            let line_plant =
                effective_so_line_plant(scope_master_opt.as_ref(), fallback, l.line_no);
            if checked_plants.insert(line_plant.clone()) {
                enforce_write(lc, &scope_company, Some(&line_plant), Permission::PostStock)?;
            }
        }
    }

    let ship_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let shipment_id = match req
        .shipment_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("SHP-{}", company.as_str()))?;
            format!("SHP-{}-{seq:04}", ship_date.format("%Y"))
        }
    };

    with_fulfillment(db, |staged| {
        stage_shipment(db, staged, caller, so_id, &req, &company, ship_date, &shipment_id)
    })
}

fn master_status(status: SalesOrderStatus) -> MasterSalesOrderStatus {
    match status {
        SalesOrderStatus::Created | SalesOrderStatus::Allocated => {
            MasterSalesOrderStatus::Confirmed
        }
        SalesOrderStatus::PartiallyShipped => MasterSalesOrderStatus::PartiallyShipped,
        SalesOrderStatus::Shipped => MasterSalesOrderStatus::Shipped,
        SalesOrderStatus::Invoiced => MasterSalesOrderStatus::Invoiced,
        SalesOrderStatus::Closed => MasterSalesOrderStatus::Closed,
        SalesOrderStatus::Cancelled => MasterSalesOrderStatus::Cancelled,
    }
}

/// Stock, the order timeline, any payment and the master quantities share one writer.
pub(super) fn with_fulfillment(
    db: &TenantDb,
    stage: impl Fn(&InMemoryEventStore) -> SalesOrdersResult<(SalesOrdersOutcome, Option<SalesOrder>)>,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    db.commit_from_snapshot(
        || {
            let staged = InMemoryEventStore::fork_from(db)?;
            let start = staged.latest_seq()?;
            let (outcome, order) = stage(&staged)?;
            let batch = staged.query(&EventFilter {
                since_seq: Some(start),
                ..Default::default()
            })?;
            Ok((outcome, order, batch))
        },
        |tx, (outcome, order, batch)| {
            if let Some(so) = order
                && let Some(mut stored) = MasterStore::get::<SalesOrderRecord>(tx, &so.id)?
            {
                for sl in &mut stored.data.lines {
                    if let Some(updated) = so.lines.iter().find(|l| l.line_no == sl.line_no) {
                        sl.qty_shipped = updated.shipped_qty;
                    }
                }
                stored.data.status = master_status(so.status);
                MasterStore::update(tx, &stored.data, stored.version)?;
            }
            TenantDb::append_events_in_tx(tx, &batch)?;
            Ok(outcome)
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn stage_shipment(
    db: &TenantDb,
    staged: &InMemoryEventStore,
    caller: SalesOrdersCaller<'_>,
    so_id: &str,
    req: &ShipSalesOrderRequest,
    company: &CompanyCode,
    ship_date: NaiveDate,
    shipment_id: &str,
) -> SalesOrdersResult<(SalesOrdersOutcome, Option<SalesOrder>)> {
    let lc = caller.as_ledger_caller();
    let (mut so, master_so_opt) = ensure_so_in_event_store(db, staged, caller.actor, company, so_id)?;
    if req.lines.is_empty() {
        enforce_write(lc, &so.company, Some(&so.plant), Permission::PostStock)?;
    } else {
        let mut verified_plants: BTreeSet<PlantId> = BTreeSet::new();
        for l in &req.lines {
            let line_plant = effective_so_line_plant(master_so_opt.as_ref(), &so.plant, l.line_no);
            if verified_plants.insert(line_plant.clone()) {
                enforce_write(lc, &so.company, Some(&line_plant), Permission::PostStock)?;
            }
        }
    }

    if master_so_opt.as_ref().is_some_and(SalesOrderRecord::is_pickup_hold) {
        return Err(SalesOrdersError::Conflict(
            "Collect payment at pickup to issue this item and print the receipt.".into(),
        ));
    }
    let so_record_for_diag = master_so_opt.clone().unwrap_or_else(|| SalesOrderRecord {
        id: so.id.clone(),
        company: so.company.clone(),
        plant_id: so.plant.clone(),
        customer_id: so.customer_id.clone(),
        customer_po: so.customer_po.clone(),
        order_date: so.order_date,
        requested_date: Some(so.requested_delivery_date),
        currency: so.currency,
        payment_terms_days: 30,
        bill_to: None,
        ship_to: None,
        status: master_status(so.status),
        lines: so
            .lines
            .iter()
            .map(|l| SalesOrderLineRecord {
                line_no: l.line_no,
                item_id: l.part_id.clone(),
                description: l.description.clone(),
                qty_ordered: l.ordered_qty,
                qty_shipped: l.shipped_qty,
                unit: l.unit,
                unit_price: l.net_unit_price,
                requested_date: l.promised_date,
                wbs_id: l.wbs_id.clone(),
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            })
            .collect(),
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    });
    let full_diag = evaluate_sales_order_diagnostics(db, company.as_str(), &so_record_for_diag)?;
    let is_stock_blocker = |b: &SalesOrderBlocker| {
        matches!(b.code.as_str(), "STOCK_SHORTAGE" | "STOCK_PARTIAL_SHORTAGE")
    };
    let is_line_scoped_blocker = |b: &SalesOrderBlocker| -> bool {
        matches!(
            b.code.as_str(),
            "SERVICE_VISIT"
                | "MATERIAL_STATUS_BLOCKED"
                | "ITEM_INACTIVE"
                | "ITEM_DISCONTINUED"
                | "ENGINEERING_ECO_HOLD"
                | "UNCATALOGED_SKU"
                | "CONFIGURED_VARIANT_CLASH"
                | "INVALID_UNIT_PRICE"
                | "BELOW_MARGIN_FLOOR"
        ) || (b.code == "INVALID_REQUESTED_DATE" && b.title.contains(" on line "))
    };
    let active_blockers: Vec<SalesOrderBlocker> = if req.lines.is_empty() {
        full_diag
            .blockers
            .iter()
            .filter(|b| b.severity.eq_ignore_ascii_case("error"))
            .cloned()
            .collect()
    } else {
        let mut req_qty_by_line: BTreeMap<u32, Decimal> = BTreeMap::new();
        for l in &req.lines {
            let qty = l.quantity_shipped.parse("quantity_shipped")?;
            if qty <= Decimal::ZERO {
                return Err(SalesOrdersError::Validation(format!(
                    "shipment line {} quantity_shipped must be greater than zero",
                    l.line_no
                )));
            }
            *req_qty_by_line.entry(l.line_no).or_insert(Decimal::ZERO) += qty;
        }

        let mut ship_scoped_so = so_record_for_diag.clone();
        ship_scoped_so
            .lines
            .retain(|line| req_qty_by_line.contains_key(&line.line_no));
        let ship_diag = evaluate_sales_order_diagnostics(db, company.as_str(), &ship_scoped_so)?;

        // A partial shipment can use its own share now. Omitting an earlier line from
        // this shipment does not make that line's stock free.
        let mut combined: Vec<SalesOrderBlocker> = full_diag
            .blockers
            .iter()
            .filter(|b| b.severity.eq_ignore_ascii_case("error") && !is_line_scoped_blocker(b))
            .filter(|b| {
                if !is_stock_blocker(b) {
                    return true;
                }
                let Some(line_no) = b.line_no else { return true };
                let Some(qty) = req_qty_by_line.get(&line_no) else { return false };
                let available = full_diag.line_availability.iter()
                    .find(|line| line.line_no == line_no)
                    .map(|line| line.available)
                    .unwrap_or_default();
                *qty > available
            })
            .cloned()
            .collect();
        combined.extend(
            ship_diag
                .blockers
                .into_iter()
                .filter(|b| b.severity.eq_ignore_ascii_case("error") && is_line_scoped_blocker(b)),
        );
        combined
    };
    if !active_blockers.is_empty() {
        let error_summaries: Vec<String> = active_blockers
            .iter()
            .map(|b| format!("[{}] {}: {}", b.department, b.title, b.detail))
            .collect();
        let message = format!(
            "Shipment blocked for sales order '{}': {}",
            so.id,
            error_summaries.join(" | ")
        );
        return Err(SalesOrdersError::Unprocessable {
            code: "SHIPMENT_BLOCKED",
            message,
            details: json!({
                "sales_order_id": so.id,
                "can_ship": false,
                "blockers": active_blockers,
            }),
        });
    }

    if req.lines.is_empty() {
        return Err(SalesOrdersError::Validation(
            "shipment must contain at least one line".into(),
        ));
    }

    let policy = build_tenant_ledger_policy(db, &so.company, "sales")?;
    let ledger = StockLedger::project(db, &so.company)?;
    type LotBalances = BTreeMap<Option<LotId>, Decimal>;
    let mut stock: BTreeMap<
        (PlantId, PartId, StockBucket),
        BTreeMap<StorageLocation, LotBalances>,
    > = BTreeMap::new();
    // Units on the shelf under their own serial numbers, oldest serial first.
    let mut serialized: BTreeMap<
        (PlantId, PartId, StockBucket, StorageLocation, Option<LotId>),
        Vec<SerialNo>,
    > = BTreeMap::new();
    for pos in ledger.positions() {
        let avail = pos.available();
        if avail <= Decimal::ZERO {
            continue;
        }
        if let Some(serial) = &pos.key.serial_no {
            serialized
                .entry((
                    pos.key.plant.clone(),
                    pos.key.part_id.clone(),
                    pos.key.bucket.clone(),
                    pos.key.storage_location.clone(),
                    pos.key.lot_id.clone(),
                ))
                .or_default()
                .push(serial.clone());
        }
        *stock
            .entry((
                pos.key.plant.clone(),
                pos.key.part_id.clone(),
                pos.key.bucket.clone(),
            ))
            .or_default()
            .entry(pos.key.storage_location.clone())
            .or_default()
            .entry(pos.key.lot_id.clone())
            .or_default() += avail;
    }

    let header_sloc = req
        .storage_location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(StorageLocation::new);

    let mut plant_groups: Vec<(PlantId, Vec<ShipmentLineInput>)> = Vec::new();
    for l in &req.lines {
        let line_plant = effective_so_line_plant(master_so_opt.as_ref(), &so.plant, l.line_no);
        let ship_qty = l.quantity_shipped.parse("quantity_shipped")?;
        let line_lot = l
            .lot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(LotId::new);
        let explicit_line_sloc = l
            .storage_location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(StorageLocation::new);

        let so_line = so.lines.iter().find(|sl| sl.line_no == l.line_no);
        let stocked = so_line.filter(|line| !policy.part_config_for(&so.company, &line.part_id).non_stock);
        let warehouses = stocked.map(|line| {
            let bucket = match &line.wbs_id {
                Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
                None => StockBucket::Unrestricted,
            };
            stock
                .entry((line_plant.clone(), line.part_id.clone(), bucket))
                .or_default()
        });
        let resolved_sloc = if let Some(explicit) = explicit_line_sloc {
            explicit
        } else if let Some(locations) = warehouses.as_ref() {
            let available = |lots: &LotBalances| -> Decimal {
                if line_lot.is_some() {
                    lots.get(&line_lot).copied().unwrap_or_default()
                } else {
                    lots.values().sum()
                }
            };
            let best_stocked = |minimum: Decimal| {
                locations
                    .iter()
                    .map(|(sl, lots)| (sl, available(lots)))
                    .filter(|(_, qty)| *qty > Decimal::ZERO && *qty >= minimum)
                    .max_by(|(sl_a, qty_a), (sl_b, qty_b)| {
                        qty_a.cmp(qty_b).then_with(|| sl_b.cmp(sl_a))
                    })
                    .map(|(sl, _)| sl.clone())
            };
            if let Some(hdr) = &header_sloc {
                if locations
                    .get(hdr)
                    .is_some_and(|lots| available(lots) > Decimal::ZERO)
                {
                    hdr.clone()
                } else {
                    best_stocked(ship_qty).unwrap_or_else(|| hdr.clone())
                }
            } else {
                best_stocked(Decimal::ZERO).unwrap_or_else(|| StorageLocation::new("MAIN"))
            }
        } else {
            header_sloc
                .clone()
                .unwrap_or_else(|| StorageLocation::new("MAIN"))
        };

        let mut serial_nos: Vec<SerialNo> = l.serial_nos.iter().map(SerialNo::new).collect();
        if let (Some(line), Some(locations)) = (stocked, warehouses) {
            let lots = locations.entry(resolved_sloc.clone()).or_default();
            let available = lots.get(&line_lot).copied().unwrap_or_default();
            let bucket = match &line.wbs_id {
                Some(wbs) => StockBucket::ProjectQStock(wbs.clone()),
                None => StockBucket::Unrestricted,
            };
            let units = serialized
                .entry((
                    line_plant.clone(),
                    line.part_id.clone(),
                    bucket,
                    resolved_sloc.clone(),
                    line_lot.clone(),
                ))
                .or_default();
            let loose = available - Decimal::from(units.len());
            // Units that went on the shelf by serial ship by serial: the oldest first, unless the
            // order names them or loose stock covers the line.
            if serial_nos.is_empty()
                && ship_qty > loose
                && ship_qty.fract().is_zero()
                && Decimal::from(units.len()) >= ship_qty
            {
                units.sort();
                let count = ship_qty.normalize().to_string().parse::<usize>().unwrap_or_default();
                serial_nos = units.drain(..count).collect();
            }
            if ship_qty > available {
                let part = &line.part_id;
                let number = line.line_no;
                let available = available.normalize();
                let unit = line.unit;
                let message = match &line_lot {
                    Some(lot) if available.is_zero() => format!(
                        "No {part} from lot {lot} is available in {resolved_sloc} at {line_plant}. Choose another lot or warehouse for line {number}."
                    ),
                    Some(lot) => format!(
                        "Lot {lot} has {available} {unit} of {part} available in {resolved_sloc} at {line_plant}. Choose another lot or reduce the quantity on line {number}."
                    ),
                    None if lots.keys().any(Option::is_some) => {
                        let mut message = format!(
                            "Choose a lot for {part} on line {number} from {resolved_sloc} at {line_plant}."
                        );
                        if available > Decimal::ZERO {
                            message.push_str(&format!(" Only {available} {unit} can ship without a lot."));
                        }
                        message
                    }
                    None => format!(
                        "Line {number} has {available} {unit} of {part} available in {resolved_sloc} at {line_plant}. Choose another warehouse or reduce the quantity."
                    ),
                };
                return Err(SalesOrdersError::Validation(message));
            }
            *lots.entry(line_lot.clone()).or_default() -= ship_qty;
        }

        let input = ShipmentLineInput {
            so_line_no: l.line_no,
            quantity: ship_qty,
            storage_location: resolved_sloc,
            lot_id: line_lot,
            serial_nos,
            source_bucket: None,
            consume_reservation: false,
        };
        if let Some((_, group_lines)) = plant_groups.iter_mut().find(|(p, _)| *p == line_plant) {
            group_lines.push(input);
        } else {
            plant_groups.push((line_plant, vec![input]));
        }
    }

    let carrier = req
        .carrier
        .clone()
        .unwrap_or_else(|| "Standard Freight".to_string());
    let tracking_no = req.tracking_no.clone();
    let total_groups = plant_groups.len();
    let group_shipment_id = |idx: usize| -> String {
        if total_groups == 1 || idx == 0 {
            shipment_id.to_owned()
        } else {
            format!("{shipment_id}-{}", idx + 1)
        }
    };

    let mut shipments = Vec::with_capacity(total_groups);
    for (idx, (ship_plant, ship_lines)) in plant_groups.into_iter().enumerate() {
        let shp = ship_sales_order(
            &mut so,
            ShipmentRequest {
                shipment_id: group_shipment_id(idx),
                ship_date,
                ship_from_plant: Some(ship_plant),
                carrier: carrier.clone(),
                tracking_no: tracking_no.clone(),
                lines: ship_lines,
            },
            &policy,
            caller.actor,
            staged,
            "sales",
        )?;
        shipments.push(shp);
    }

    let primary_shipment = shipments.first().cloned().ok_or_else(|| {
        SalesOrdersError::Internal("shipment execution produced no shipment record".into())
    })?;
    let mut payload = json!({
        "sales_order": so,
        "shipment": primary_shipment,
    });
    if shipments.len() > 1
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert(
            "shipments".to_string(),
            serde_json::to_value(&shipments).unwrap_or(Value::Null),
        );
    }

    let event = json!({
        "kind": "so.shipped",
        "company": company.as_str(),
        "sales_order_id": so.id,
        "shipment_id": shipment_id,
        "status": master_status(so.status),
        "actor": caller.actor.id,
    });
    Ok((SalesOrdersOutcome::with_event(payload, event), Some(so)))
}

/// Reschedules the requested delivery date across a sales order and its lines.
pub fn reschedule_order(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    so_id: &str,
    req: RescheduleSalesOrderRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))?
        .ok_or_else(|| SalesOrdersError::NotFound(format!("sales order '{so_id}' not found")))?;
    if stored.data.company != company {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    if stored.status.eq_ignore_ascii_case("archived") {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' is archived"
        )));
    }
    enforce_write_any(
        lc,
        &company,
        Some(&stored.data.plant_id),
        PERMS_RESCHEDULE_SALES,
    )?;
    let pickup = stored.data.is_pickup_hold();
    if pickup {
        enforce_write(lc, &company, Some(&stored.data.plant_id), Permission::WriteSales)?;
        if req.expected_version != Some(stored.version)
            || stored.data.status != MasterSalesOrderStatus::Confirmed
            || stored.data.lines.iter().any(|line| !line.qty_shipped.is_zero())
        {
            return Err(SalesOrdersError::Conflict(
                "This pickup changed. Review the latest details before editing it.".into(),
            ));
        }
    } else if req.staff_note.is_some() {
        return Err(SalesOrdersError::Validation("Choose a pickup to change its staff note.".into()));
    } else if req.expected_version.is_some_and(|v| v != stored.version) {
        return Err(SalesOrdersError::Conflict("This order changed. Review its dates before rescheduling.".into()));
    }
    crate::workbench::ensure_sales_order_editable(&stored.data, "reschedule")?;

    let new_date = parse_date_opt(
        req.requested_date.as_deref().or(req.due_date.as_deref()),
        "requested_date",
    )?
    .ok_or_else(|| SalesOrdersError::Validation("requested_date or due_date is required".into()))?;
    if new_date < stored.data.order_date {
        return Err(SalesOrdersError::Validation(format!(
            "requested_date ({new_date}) cannot precede order_date ({}) on sales order '{}'",
            stored.data.order_date, stored.data.id
        )));
    }

    let mut updated = stored.data;
    let previous = updated.requested_date.replace(new_date);
    let new_date_str = new_date.to_string();
    for l in &mut updated.lines {
        l.requested_date = Some(new_date);
        if let Some(Value::Object(cfg)) = l.configuration_json.as_mut()
            && cfg.contains_key("backorder_requested_date")
        {
            cfg.insert(
                "backorder_requested_date".to_string(),
                Value::String(new_date_str.clone()),
            );
        }
    }
    let reason = if pickup {
        if let Some(note) = req.staff_note {
            super::pickup::edit_staff_note(&mut updated, note)?;
        }
        "Pickup details changed"
    } else {
        req.reason.as_deref().map(str::trim).filter(|v| !v.is_empty())
            .unwrap_or("Requested ship date changed")
    };
    let jobs = schedule::save(db, caller, &updated, stored.version, previous, new_date, reason)?;

    let event = json!({
        "kind": "so.rescheduled",
        "work_order_ids": jobs,
        "company": company.as_str(),
        "sales_order_id": updated.id,
        "requested_date": new_date.to_string(),
        "actor": caller.actor.id,
    });
    Ok(SalesOrdersOutcome::with_event(
        json!({ "sales_order": updated, "work_order_ids": jobs }),
        event,
    ))
}

/// Cancels an unshipped sales order and appends `so.cancelled`.
pub fn cancel_order(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    so_id: &str,
    req: CancelSalesOrderRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, so_id))?
        .ok_or_else(|| SalesOrdersError::NotFound(format!("sales order '{so_id}' not found")))?;
    if stored.data.company != company {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    if stored.status.eq_ignore_ascii_case("archived") {
        return Err(SalesOrdersError::NotFound(format!(
            "sales order '{so_id}' is archived"
        )));
    }
    enforce_write_any(
        lc,
        &company,
        Some(&stored.data.plant_id),
        PERMS_WRITE_OR_CANCEL_SALES,
    )?;
    crate::workbench::ensure_sales_order_editable(&stored.data, "cancel")?;

    if stored.data.status == MasterSalesOrderStatus::PartiallyShipped
        || stored
            .data
            .lines
            .iter()
            .any(|l| l.qty_shipped > Decimal::ZERO)
    {
        return Err(SalesOrdersError::Validation(format!(
            "sales order '{so_id}' already has shipped quantities and cannot be cancelled"
        )));
    }

    let mut updated = stored.data;
    let changes = bomcad_books::cancel_order_appointments(db, &updated, &caller.actor.id)?;
    updated.status = MasterSalesOrderStatus::Cancelled;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &caller.actor.id,
        "sales",
        "so",
        so_id,
        "so.cancelled",
        json!({
            "sales_order_id": so_id,
            "reason": req.reason.unwrap_or_else(|| "Cancelled via API".to_string()),
        }),
    );
    let (mut events, versions): (Vec<_>, Vec<_>) = changes.into_iter().unzip();
    events.push(ev);
    let expected = events.iter().zip(versions)
        .map(|(event, version)| (event.aggregate_type.as_str(), event.aggregate_id.as_str(), version))
        .collect::<Vec<_>>();
    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &updated, stored.version)?;
        TenantDb::append_expected_in_tx(tx, &expected, &events)?;
        Ok(())
    })?;

    let event = json!({
        "kind": "so.cancelled",
        "company": company.as_str(),
        "sales_order_id": updated.id,
        "actor": caller.actor.id,
    });
    Ok(SalesOrdersOutcome::with_event(
        json!({ "sales_order": updated }),
        event,
    ))
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{Actor, CompanyCode, Currency, Role, Unit};

    use super::*;

    fn seed_order(db: &TenantDb, id: &str, status: MasterSalesOrderStatus, qty_shipped: &str, backorder_date: Option<&str>) {
        let cfg = backorder_date.map(|d| {
            json!({
                "is_backorder_split": true,
                "backorder_requested_date": d
            })
        });
        let so: SalesOrderRecord = serde_json::from_value(json!({
            "id": id,
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-FUL-1",
            "order_date": "2026-06-10",
            "requested_date": "2026-06-25",
            "currency": Currency::USD,
            "status": status,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-A",
                "description": "Valve Assembly",
                "qty_ordered": "10",
                "qty_shipped": qty_shipped,
                "unit": Unit::Ea,
                "unit_price": "150.00",
                "requested_date": backorder_date.unwrap_or("2026-06-25"),
                "configuration_json": cfg
            }]
        }))
        .expect("sales order");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &so)?;
            Ok(())
        })
        .expect("seed order");
    }

    #[test]
    fn reschedule_guards_terminal_and_order_date_and_updates_backorder_requested_date() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let rep = Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        };
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };

        for status in [
            MasterSalesOrderStatus::Cancelled,
            MasterSalesOrderStatus::Closed,
            MasterSalesOrderStatus::Shipped,
            MasterSalesOrderStatus::Invoiced,
        ] {
            let so_id = format!("SO-RESCHED-TERM-{}", status.as_str());
            seed_order(&db, &so_id, status, "0", None);
            let err = reschedule_order(
                &db,
                caller,
                &so_id,
                RescheduleSalesOrderRequest {
                    company: Some("US01".to_string()),
                    requested_date: Some("2026-07-10".to_string()),
                    ..Default::default()
                },
            )
            .expect_err("terminal order cannot be rescheduled");
            assert!(
                matches!(err, SalesOrdersError::Validation(ref m) if m.contains(status.as_str())),
                "unexpected error for {status:?}: {err:?}"
            );
        }

        // Reject requested_date earlier than order_date.
        seed_order(
            &db,
            "SO-SPLIT-DATE",
            MasterSalesOrderStatus::Confirmed,
            "0",
            Some("2026-06-01"),
        );
        let err = reschedule_order(
            &db,
            caller,
            "SO-SPLIT-DATE",
            RescheduleSalesOrderRequest {
                company: Some("US01".to_string()),
                requested_date: Some("2026-06-05".to_string()),
                ..Default::default()
            },
        )
        .expect_err("date before order_date fails");
        assert!(
            matches!(err, SalesOrdersError::Validation(ref m) if m.contains("cannot precede order_date")),
            "unexpected error: {err:?}"
        );

        // Rescheduling updates line.requested_date and configuration_json.backorder_requested_date.
        let ok = reschedule_order(
            &db,
            caller,
            "SO-SPLIT-DATE",
            RescheduleSalesOrderRequest {
                company: Some("US01".to_string()),
                requested_date: Some("2026-07-15".to_string()),
                reason: Some("Aligned with customer delivery window".to_string()),
                ..Default::default()
            },
        )
        .expect("reschedule succeeds");
        assert_eq!(
            ok.data["sales_order"]["lines"][0]["requested_date"],
            "2026-07-15"
        );
        assert_eq!(
            ok.data["sales_order"]["lines"][0]["configuration_json"]["backorder_requested_date"],
            "2026-07-15"
        );

        let stored = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-SPLIT-DATE"))
            .expect("read")
            .expect("order");
        let diag = evaluate_sales_order_diagnostics(&db, "US01", &stored.data).expect("diag");
        assert!(
            !diag
                .blockers
                .iter()
                .any(|b| b.code == "INVALID_REQUESTED_DATE"),
            "rescheduling should clear stale backorder_requested_date blocker: {:?}",
            diag.blockers
        );
    }

    #[test]
    fn cancel_order_rejects_terminal_and_shipped_orders_but_allows_open_unshipped() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let rep = Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        };
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };

        for (status, shipped) in [
            (MasterSalesOrderStatus::PartiallyShipped, "0"),
            (MasterSalesOrderStatus::Shipped, "10"),
            (MasterSalesOrderStatus::Invoiced, "10"),
            (MasterSalesOrderStatus::Closed, "0"),
            (MasterSalesOrderStatus::Cancelled, "0"),
        ] {
            let so_id = format!("SO-CANCEL-GUARD-{}", status.as_str());
            seed_order(&db, &so_id, status, shipped, None);
            let err = cancel_order(
                &db,
                caller,
                &so_id,
                CancelSalesOrderRequest {
                    company: Some("US01".to_string()),
                    reason: Some("Customer request".to_string()),
                },
            )
            .expect_err("non-cancellable order rejected");
            assert!(
                matches!(err, SalesOrdersError::Validation(_)),
                "unexpected error for {status:?}: {err:?}"
            );
        }

        seed_order(&db, "SO-CANCEL-OPEN", MasterSalesOrderStatus::Confirmed, "0", None);
        let ok = cancel_order(
            &db,
            caller,
            "SO-CANCEL-OPEN",
            CancelSalesOrderRequest {
                company: Some("US01".to_string()),
                reason: Some("Deferred".to_string()),
            },
        )
        .expect("unshipped confirmed order cancels");
        assert_eq!(ok.data["sales_order"]["status"], "cancelled");
    }
}
