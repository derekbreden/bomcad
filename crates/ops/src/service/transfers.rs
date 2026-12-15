//! Multi-plant stock visibility matrix and inter-plant Stock Transfer Order (STO) execution.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    Actor, CompanyCode, EventEnvelope, EventStore, PartId, Permission, PlantId, Qty, StorageLocation,
};
use bomcad_ledger::inventory_service::{
    FlexDec, apply_sto_receipt_to_row, apply_sto_ship_to_row, build_tenant_ledger_policy,
    enforce_read, enforce_write, enforce_write_any, is_sto_dest_sloc_valid_for_plant,
    list_all_master, parse_date_opt, resolve_company_code, resolve_plant_primary_storage_location,
    sto_remaining_unshipped, trim_non_empty,
};
use bomcad_ledger::{LedgerService, MovementRequest, MovementType, StockBucket, StockLedger};
use bomcad_master::{
    ItemKind, ItemRecord, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::{StoRow, TenantDb};
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{OpsEngine, WorkOrderId};

use super::hydration::{is_non_stock_po_line_category, map_ops_wo_status_to_master};
use super::{OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult, PERMS_EXPEDITE_TRANSFER};

#[derive(Debug, Default, Deserialize)]
pub struct MultiPlantStockQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub shortages_only: Option<bool>,
}

#[derive(Debug, Default, Clone)]
pub struct PlantStock {
    pub unrestricted: Decimal,
    pub quarantined: Decimal,
    pub reserved: Decimal,
    pub safety_stock: Decimal,
    pub open_demand_qty: Decimal,
    ledger_in_transit_in: Decimal,
    sto_in_transit_in: Decimal,
    sto_in_transit_out: Decimal,
    open_po_qty: Decimal,
    open_wo_qty: Decimal,
}

impl PlantStock {
    pub fn in_transit(&self) -> Decimal {
        self.ledger_in_transit_in.max(self.sto_in_transit_in)
    }

    fn available(&self) -> Decimal {
        (self.unrestricted - self.reserved).max(Decimal::ZERO)
    }

    fn after_commitments(&self) -> Decimal {
        self.available() - self.open_demand_qty - self.safety_stock
    }

    /// An incoming delivery can cover a future shortage but cannot be sent to another plant today.
    pub fn transferable(&self) -> Decimal {
        self.after_commitments().max(Decimal::ZERO)
    }

    fn projected(&self) -> Decimal {
        self.after_commitments() + self.in_transit() + self.open_po_qty + self.open_wo_qty
    }
}

pub struct PlantStockReport {
    pub plant_names: BTreeMap<String, String>,
    pub active_transfers: Vec<Value>,
    item_names: BTreeMap<String, String>,
    part_ids: BTreeSet<String>,
    metrics: BTreeMap<(String, String), PlantStock>,
}

impl PlantStockReport {
    pub fn stock(&self, part: &str, plant: &str) -> PlantStock {
        self.metrics.get(&(part.into(), plant.into())).cloned().unwrap_or_default()
    }
}

#[derive(Debug, Deserialize)]
pub struct ExpediteTransferBody {
    #[serde(default)]
    pub company: Option<String>,
    pub from_plant_id: String,
    pub to_plant_id: String,
    pub part_id: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub required_date: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub linked_work_order_id: Option<String>,
    #[serde(default)]
    pub linked_sales_order_id: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default, alias = "to_storage_location")]
    pub dest_storage_location: Option<String>,
    #[serde(default)]
    pub dispatch_now: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ShipTransferBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(
        default,
        alias = "from_storage_location",
        alias = "storage_location"
    )]
    pub source_storage_location: Option<String>,
    #[serde(default, alias = "to_storage_location")]
    pub dest_storage_location: Option<String>,
    #[serde(default, alias = "quantity")]
    pub qty: Option<FlexDec>,
    #[serde(default)]
    pub posting_date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReceiveTransferBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "dest_storage_location", alias = "to_storage_location")]
    pub storage_location: Option<String>,
    #[serde(default, alias = "quantity")]
    pub qty: Option<FlexDec>,
    #[serde(default)]
    pub posting_date: Option<String>,
}

pub fn plant_stock_report(
    db: &TenantDb,
    actor: &Actor,
    company: &CompanyCode,
    part_filter: Option<String>,
) -> OpsServiceResult<PlantStockReport> {
    let mut plant_records = list_all_master::<PlantRecord>(db, company)?;
    plant_records.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    let mut plant_names: BTreeMap<String, String> = BTreeMap::new();
    for pl in &plant_records {
        if actor.can_access_scope(company, Some(&pl.plant_id)) {
            plant_names.insert(pl.plant_id.as_str().to_string(), pl.name.clone());
        }
    }

    let items = list_all_master::<ItemRecord>(db, company)?;
    let mut item_names: BTreeMap<String, String> = BTreeMap::new();
    let mut part_ids: BTreeSet<String> = BTreeSet::new();
    let mut metrics: BTreeMap<(String, String), PlantStock> = BTreeMap::new();
    for item in &items {
        let pid = item.id.as_str().to_string();
        item_names.insert(pid.clone(), item.name.clone());
        if part_filter.as_deref().is_none_or(|f| f == pid) {
            for (plant, cfg) in &item.plant_mrp {
                metrics.entry((pid.clone(), plant.clone())).or_default().safety_stock =
                    cfg.safety_stock.max(Decimal::ZERO);
            }
        }
        if part_filter.as_deref().is_none_or(|f| f == pid)
            && !matches!(item.kind, ItemKind::Service | ItemKind::NonInventory)
        {
            part_ids.insert(pid);
        }
    }
    if let Some(ref pf) = part_filter {
        part_ids.insert(pf.clone());
    }

    let ledger = StockLedger::project(db, company)?;
    for pos in ledger.positions() {
        if !actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        let pid = pos.key.part_id.as_str().to_string();
        if part_filter.as_deref().is_some_and(|f| f != pid) {
            continue;
        }
        let pl_id = pos.key.plant.as_str().to_string();
        plant_names
            .entry(pl_id.clone())
            .or_insert_with(|| pl_id.clone());
        part_ids.insert(pid.clone());
        let entry = metrics.entry((pid, pl_id)).or_default();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                entry.unrestricted += pos.on_hand;
                entry.reserved += pos.reserved;
            }
            StockBucket::Quarantine => {
                entry.quarantined += pos.on_hand;
            }
            StockBucket::InTransit => {
                entry.ledger_in_transit_in += pos.on_hand;
            }
            _ => {}
        }
    }

    let sto_rows = db.list_stos(company, None, None)?;
    let mut active_transfers = Vec::new();
    for sto in &sto_rows {
        let st_lower = sto.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
            continue;
        }
        if part_filter.as_deref().is_some_and(|f| f != sto.part_id) {
            continue;
        }
        let sup_pid = PlantId::new(&sto.supplying_plant);
        let rec_pid = PlantId::new(&sto.receiving_plant);
        let sup_ok = actor.can_access_scope(company, Some(&sup_pid));
        let rec_ok = actor.can_access_scope(company, Some(&rec_pid));
        if !sup_ok && !rec_ok {
            continue;
        }
        let qty_ordered = sto
            .qty_ordered_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_in_transit = sto
            .qty_in_transit_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let qty_received = sto
            .qty_received_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let open_qty = (qty_ordered - qty_received).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let effective_in_transit = qty_in_transit.min(open_qty);
        let unshipped = (open_qty - effective_in_transit).max(Decimal::ZERO);
        part_ids.insert(sto.part_id.clone());
        if rec_ok {
            plant_names
                .entry(sto.receiving_plant.clone())
                .or_insert_with(|| sto.receiving_plant.clone());
            let rec_entry = metrics
                .entry((sto.part_id.clone(), sto.receiving_plant.clone()))
                .or_default();
            rec_entry.sto_in_transit_in += effective_in_transit;
            rec_entry.open_po_qty += unshipped;
        }
        if sup_ok {
            plant_names
                .entry(sto.supplying_plant.clone())
                .or_insert_with(|| sto.supplying_plant.clone());
            let sup_entry = metrics
                .entry((sto.part_id.clone(), sto.supplying_plant.clone()))
                .or_default();
            sup_entry.sto_in_transit_out += effective_in_transit;
            sup_entry.open_demand_qty += unshipped;
        }

        let extra: Value = serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
        active_transfers.push(json!({
            "sto_id": sto.sto_id,
            "transfer_id": sto.sto_id,
            "supplying_plant": sto.supplying_plant,
            "from_plant_id": sto.supplying_plant,
            "receiving_plant": sto.receiving_plant,
            "to_plant_id": sto.receiving_plant,
            "part_id": sto.part_id,
            "qty_ordered": qty_ordered.normalize().to_string(),
            "qty_in_transit": effective_in_transit.normalize().to_string(),
            "qty_received": qty_received.normalize().to_string(),
            "open_qty": open_qty.normalize().to_string(),
            "due_date": sto.due_date,
            "status": sto.status,
            "priority": extra.get("priority").and_then(|v| v.as_str()).unwrap_or("normal"),
            "dest_storage_location": extra.get("dest_storage_location").and_then(|v| v.as_str()),
            "linked_work_order_id": extra.get("linked_work_order_id").and_then(|v| v.as_str()),
            "linked_sales_order_id": extra.get("linked_sales_order_id").and_then(|v| v.as_str()),
            "notes": extra.get("notes").and_then(|v| v.as_str()),
            "updated_at": sto.updated_at,
        }));
    }

    let pos = list_all_master::<PurchaseOrderRecord>(db, company)?;
    for po in &pos {
        if !matches!(
            po.status,
            PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
        ) {
            continue;
        }
        if !actor.can_access_scope(company, Some(&po.plant_id)) {
            continue;
        }
        let pl_id = po.plant_id.as_str().to_string();
        for line in &po.lines {
            if is_non_stock_po_line_category(&line.item_category) {
                continue;
            }
            let pid = line.item_id.as_str().to_string();
            if part_filter.as_deref().is_some_and(|f| f != pid) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(pid.clone());
                metrics.entry((pid, pl_id.clone())).or_default().open_po_qty += open_qty;
            }
        }
    }

    let mut ops_replay = OpsEngine::new("ops-multi-plant-stock");
    ops_replay.replay_orders_from_store(db, Some(company))?;
    let wos = list_all_master::<WorkOrderRecord>(db, company)?;
    let mut seen_wos: BTreeSet<String> = BTreeSet::new();
    for wo in &wos {
        seen_wos.insert(wo.id.clone());
        let ops_wo_opt = ops_replay.work_orders().get(&WorkOrderId::new(&wo.id));
        let eff_status = ops_wo_opt
            .map(|o| map_ops_wo_status_to_master(&ops_replay, o))
            .unwrap_or(wo.status);
        if !matches!(
            eff_status,
            MasterWorkOrderStatus::Planned
                | MasterWorkOrderStatus::Released
                | MasterWorkOrderStatus::InProgress
                | MasterWorkOrderStatus::OnHold
        ) {
            continue;
        }
        if !actor.can_access_scope(company, Some(&wo.plant_id)) {
            continue;
        }
        let pl_id = wo.plant_id.as_str().to_string();
        let fg_pid = wo.item_id.as_str().to_string();
        if part_filter.as_deref().is_none_or(|f| f == fg_pid) {
            let qty_completed = ops_wo_opt
                .map(|o| o.completed_qty.max(wo.qty_completed))
                .unwrap_or(wo.qty_completed);
            let qty_scrapped = ops_wo_opt
                .map(|o| o.scrapped_qty.max(wo.qty_scrapped))
                .unwrap_or(wo.qty_scrapped);
            let open_wo = (wo.qty_ordered - qty_completed - qty_scrapped).max(Decimal::ZERO);
            if open_wo > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(fg_pid.clone());
                metrics
                    .entry((fg_pid, pl_id.clone()))
                    .or_default()
                    .open_wo_qty += open_wo;
            }
        }
        if !wo.components.is_empty() {
            for comp in &wo.components {
                let pid = comp.part_id.as_str().to_string();
                if part_filter.as_deref().is_some_and(|f| f != pid) {
                    continue;
                }
                let open_req = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
                if open_req > Decimal::ZERO {
                    plant_names
                        .entry(pl_id.clone())
                        .or_insert_with(|| pl_id.clone());
                    part_ids.insert(pid.clone());
                    metrics
                        .entry((pid, pl_id.clone()))
                        .or_default()
                        .open_demand_qty += open_req;
                }
            }
        } else if let Some(ops_wo) = ops_wo_opt {
            for res in &ops_wo.reservations {
                let pid = res.part_id.as_str().to_string();
                if part_filter.as_deref().is_some_and(|f| f != pid) {
                    continue;
                }
                let open_req = res.remaining_qty();
                if open_req > Decimal::ZERO {
                    plant_names
                        .entry(pl_id.clone())
                        .or_insert_with(|| pl_id.clone());
                    part_ids.insert(pid.clone());
                    metrics
                        .entry((pid, pl_id.clone()))
                        .or_default()
                        .open_demand_qty += open_req;
                }
            }
        }
    }
    for ops_wo in ops_replay.work_orders().values() {
        if seen_wos.contains(ops_wo.id.as_str()) {
            continue;
        }
        if matches!(
            map_ops_wo_status_to_master(&ops_replay, ops_wo),
            MasterWorkOrderStatus::Completed
                | MasterWorkOrderStatus::Closed
                | MasterWorkOrderStatus::Cancelled
        ) {
            continue;
        }
        if !actor.can_access_scope(company, Some(&ops_wo.plant)) {
            continue;
        }
        let pl_id = ops_wo.plant.as_str().to_string();
        let fg_pid = ops_wo.part_id.as_str().to_string();
        if part_filter.as_deref().is_none_or(|f| f == fg_pid) {
            let open_wo = ops_wo.remaining_qty_to_produce();
            if open_wo > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(fg_pid.clone());
                metrics
                    .entry((fg_pid, pl_id.clone()))
                    .or_default()
                    .open_wo_qty += open_wo;
            }
        }
        for res in &ops_wo.reservations {
            let pid = res.part_id.as_str().to_string();
            if part_filter.as_deref().is_some_and(|f| f != pid) {
                continue;
            }
            let open_req = res.remaining_qty();
            if open_req > Decimal::ZERO {
                plant_names
                    .entry(pl_id.clone())
                    .or_insert_with(|| pl_id.clone());
                part_ids.insert(pid.clone());
                metrics
                    .entry((pid, pl_id.clone()))
                    .or_default()
                    .open_demand_qty += open_req;
            }
        }
    }

    let sos = list_all_master::<SalesOrderRecord>(db, company)?;
    for so in &sos {
        if !matches!(
            so.status,
            MasterSalesOrderStatus::Confirmed
                | MasterSalesOrderStatus::InProduction
                | MasterSalesOrderStatus::PartiallyShipped
        ) {
            continue;
        }
        for line in &so.lines {
            let pid = line.item_id.as_str().to_string();
            if part_filter.as_deref().is_some_and(|f| f != pid) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let line_plant = line
                .configuration_json
                .as_ref()
                .and_then(|v| v.get("fulfillment_plant_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PlantId::new)
                .unwrap_or_else(|| so.plant_id.clone());
            if !actor.can_access_scope(company, Some(&line_plant)) {
                continue;
            }
            let pl_id = line_plant.as_str().to_string();
            plant_names
                .entry(pl_id.clone())
                .or_insert_with(|| pl_id.clone());
            part_ids.insert(pid.clone());
            metrics
                .entry((pid, pl_id))
                .or_default()
                .open_demand_qty += open_qty;
        }
    }

    Ok(PlantStockReport { plant_names, active_transfers, item_names, part_ids, metrics })
}

pub fn get_multi_plant_stock(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    query: &MultiPlantStockQuery,
) -> OpsServiceResult<Value> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(lcaller, &company)?;

    let part_filter = trim_non_empty(query.part_id.as_deref());
    let shortages_only = query.shortages_only.unwrap_or(false);

    let report = plant_stock_report(db, caller.actor, &company, part_filter)?;
    let PlantStockReport { plant_names, item_names, part_ids, .. } = &report;
    let plants_json: Vec<Value> = plant_names
        .iter()
        .map(|(plant_id, name)| json!({ "plant_id": plant_id, "name": name }))
        .collect();

    let mut parts_json = Vec::new();
    for pid in part_ids {
        let mut total_unrestricted = Decimal::ZERO;
        let mut total_quarantined = Decimal::ZERO;
        let mut total_in_transit = Decimal::ZERO;
        let mut by_plant = Vec::with_capacity(plant_names.len());
        let mut deficits: Vec<(String, Decimal)> = Vec::new();
        let mut surpluses: Vec<(String, Decimal)> = Vec::new();
        let mut has_shortage = false;

        for (pl_id, pl_name) in plant_names {
            let m = report.stock(pid, pl_id);
            let net_atp = m.projected();
            let transferable = m.transferable();
            total_unrestricted += m.unrestricted;
            total_quarantined += m.quarantined;
            total_in_transit += m.in_transit();

            if net_atp < Decimal::ZERO {
                has_shortage = true;
                deficits.push((pl_id.clone(), -net_atp));
            } else if transferable > Decimal::ZERO {
                surpluses.push((pl_id.clone(), transferable));
            }

            by_plant.push(json!({
                "plant_id": pl_id,
                "plant_name": pl_name,
                "unrestricted": m.unrestricted.normalize().to_string(),
                "quarantined": m.quarantined.normalize().to_string(),
                "reserved": m.reserved.normalize().to_string(),
                "safety_stock": m.safety_stock.normalize().to_string(),
                "in_transit_in": m.in_transit().normalize().to_string(),
                "in_transit_out": m.sto_in_transit_out.normalize().to_string(),
                "open_po_qty": m.open_po_qty.normalize().to_string(),
                "open_wo_qty": m.open_wo_qty.normalize().to_string(),
                "open_demand_qty": m.open_demand_qty.normalize().to_string(),
                "available": m.available().normalize().to_string(),
                "transferable_qty": transferable.normalize().to_string(),
                "net_atp": net_atp.normalize().to_string(),
            }));
        }

        if shortages_only && !has_shortage {
            continue;
        }

        deficits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        surpluses.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

        let mut transfer_recommendations = Vec::new();
        for (to_plant_id, shortage_qty) in &deficits {
            let mut remaining = *shortage_qty;
            for (from_plant_id, donor_avail) in &mut surpluses {
                if remaining <= Decimal::ZERO {
                    break;
                }
                if *donor_avail <= Decimal::ZERO || from_plant_id == to_plant_id {
                    continue;
                }
                let transferable_snapshot = *donor_avail;
                let suggested = remaining.min(*donor_avail);
                *donor_avail -= suggested;
                remaining -= suggested;
                transfer_recommendations.push(json!({
                    "from_plant_id": from_plant_id,
                    "to_plant_id": to_plant_id,
                    "transferable_qty": transferable_snapshot.normalize().to_string(),
                    "shortage_qty": shortage_qty.normalize().to_string(),
                    "suggested_transfer_qty": suggested.normalize().to_string(),
                }));
            }
        }

        let name = item_names
            .get(pid)
            .cloned()
            .unwrap_or_else(|| pid.clone());
        parts_json.push(json!({
            "part_id": pid,
            "name": name,
            "total_unrestricted": total_unrestricted.normalize().to_string(),
            "total_quarantined": total_quarantined.normalize().to_string(),
            "total_in_transit": total_in_transit.normalize().to_string(),
            "by_plant": by_plant,
            "transfer_recommendations": transfer_recommendations,
        }));
    }

    Ok(json!({
        "company": company.as_str(),
        "plants": plants_json,
        "parts": parts_json,
        "active_transfers": report.active_transfers,
    }))
}

pub fn expedite_transfer(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    req: ExpediteTransferBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(lcaller, &company, None, PERMS_EXPEDITE_TRANSFER)?;

    let from_plant_str = req.from_plant_id.trim().to_string();
    let to_plant_str = req.to_plant_id.trim().to_string();
    let part_id_str = req.part_id.trim().to_string();
    if from_plant_str.is_empty() || to_plant_str.is_empty() {
        return Err(OpsServiceError::Validation(
            "Choose a source plant and a destination plant.".into(),
        ));
    }
    if from_plant_str == to_plant_str {
        return Err(OpsServiceError::Validation(
            "Source plant and destination plant must be different.".into(),
        ));
    }
    if part_id_str.is_empty() {
        return Err(OpsServiceError::Validation("Choose a part to transfer.".into()));
    }
    let qty = req.qty.parse("qty")?;
    if qty <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "Transfer quantity must be greater than zero.".into(),
        ));
    }
    let priority = trim_non_empty(req.priority.as_deref())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "expedite".to_string());
    if !matches!(priority.as_str(), "normal" | "expedite" | "critical") {
        return Err(OpsServiceError::Validation(format!(
            "Unsupported priority '{priority}'; expected 'normal', 'expedite', or 'critical'."
        )));
    }

    let from_plant = PlantId::new(&from_plant_str);
    let to_plant = PlantId::new(&to_plant_str);
    let part_id = PartId::new(&part_id_str);
    enforce_write_any(lcaller, &company, Some(&from_plant), PERMS_EXPEDITE_TRANSFER)?;
    enforce_write_any(lcaller, &company, Some(&to_plant), PERMS_EXPEDITE_TRANSFER)?;

    let mut plants = list_all_master::<PlantRecord>(db, &company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    let plant_id_set: BTreeSet<&str> = plants.iter().map(|p| p.plant_id.as_str()).collect();
    if !plant_id_set.contains(from_plant_str.as_str()) {
        return Err(OpsServiceError::Validation(format!(
            "Source plant '{from_plant_str}' was not found in company '{}'.",
            company.as_str()
        )));
    }
    if !plant_id_set.contains(to_plant_str.as_str()) {
        return Err(OpsServiceError::Validation(format!(
            "Destination plant '{to_plant_str}' was not found in company '{}'.",
            company.as_str()
        )));
    }

    let today = Utc::now().date_naive();
    let required_date = parse_date_opt(req.required_date.as_deref(), "required_date")?.unwrap_or(today);
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

    let ledger = StockLedger::project(db, &company)?;
    let sloc_hint = trim_non_empty(req.storage_location.as_deref());
    let mut source_positions: Vec<_> = ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == from_plant
                && pos.key.part_id == part_id
                && pos.key.bucket == StockBucket::Unrestricted
                && pos.available() > Decimal::ZERO
                && sloc_hint
                    .as_deref()
                    .is_none_or(|sl| pos.key.storage_location.as_str() == sl)
        })
        .cloned()
        .collect();
    source_positions.sort_by(|a, b| {
        a.key
            .storage_location
            .cmp(&b.key.storage_location)
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });
    let available_at_from: Decimal = source_positions.iter().map(|p| p.available()).sum();

    let can_post_stock = !caller.is_agent && caller.actor.has_permission(Permission::PostStock);
    let should_dispatch = match req.dispatch_now {
        Some(true) => {
            if !can_post_stock {
                return Err(OpsServiceError::Forbidden(
                    "Ask the warehouse to ship this transfer. Your account can request stock but cannot ship it."
                        .into(),
                ));
            }
            if available_at_from < qty {
                return Err(OpsServiceError::Validation(format!(
                    "Source plant '{from_plant_str}' has only {} unrestricted available units of '{part_id_str}'; cannot dispatch {}.",
                    available_at_from.normalize(),
                    qty.normalize()
                )));
            }
            true
        }
        Some(false) | None => false,
    };

    let seq = db.next_sequence(&format!("STO-EXP-{}", company.as_str()))?;
    let transfer_id = format!("STO-EXP-{seq:04}");

    let resolved_dest_sloc = trim_non_empty(req.dest_storage_location.as_deref())
        .map(StorageLocation::new)
        .unwrap_or_else(|| {
            resolve_plant_primary_storage_location(&ledger, &to_plant, Some(&part_id))
        });

    let mut movement_ids: Vec<String> = Vec::new();
    if should_dispatch {
        let policy = build_tenant_ledger_policy(db, &company, "ops-transfer")?;
        let mut remaining = qty;
        for pos in &source_positions {
            if remaining <= Decimal::ZERO {
                break;
            }
            let take = remaining.min(pos.available());
            if take <= Decimal::ZERO {
                continue;
            }
            let mvt = MovementRequest {
                movement_type: MovementType::StoShip,
                company: company.clone(),
                plant: from_plant.clone(),
                storage_location: pos.key.storage_location.clone(),
                part_id: part_id.clone(),
                qty: Qty::new(take, pos.base_unit),
                posting_date,
                occurred_at: None,
                bucket: StockBucket::Unrestricted,
                dest_plant: Some(to_plant.clone()),
                dest_storage_location: Some(resolved_dest_sloc.clone()),
                dest_bucket: Some(StockBucket::InTransit),
                unit_cost: None,
                currency: None,
                fx_rate: None,
                lot_id: pos.key.lot_id.clone(),
                serial_no: pos.key.serial_no.clone(),
                reference: format!("STO:{transfer_id}"),
                order_id: Some(transfer_id.clone()),
                planned_qty: None,
                wbs_id: None,
                cost_center: None,
                partner_company: None,
                source_plant: None,
                source_storage_location: None,
                consume_reservation: false,
                reason: Some(
                    trim_non_empty(req.notes.as_deref())
                        .unwrap_or_else(|| format!("Expedite transfer {transfer_id} ({priority})")),
                ),
                git_commit: None,
                correlation_id: None,
                reverses_event_id: None,
                service_fee_total: None,
                dest_inventory_class: None,
                target_layer_id: None,
            };
            let res = LedgerService::post_movement(db, caller.actor, &policy, mvt)?;
            movement_ids.push(res.stock_event_id.to_string());
            remaining -= take;
        }
    }

    let from_plant_remaining_stock = if should_dispatch {
        (available_at_from - qty).max(Decimal::ZERO)
    } else {
        available_at_from
    };
    let status = if should_dispatch {
        "in_transit"
    } else {
        "open"
    };
    let sto_payload = json!({
        "sto_id": transfer_id,
        "transfer_id": transfer_id,
        "company": company.as_str(),
        "supplying_plant": from_plant_str,
        "receiving_plant": to_plant_str,
        "part_id": part_id_str,
        "qty_ordered": qty.normalize().to_string(),
        "qty_in_transit": if should_dispatch { qty.normalize().to_string() } else { "0".to_string() },
        "qty_received": "0",
        "due_date": required_date.to_string(),
        "status": status,
        "priority": priority,
        "dispatched": should_dispatch,
        "dest_storage_location": resolved_dest_sloc.as_str(),
        "linked_work_order_id": trim_non_empty(req.linked_work_order_id.as_deref()),
        "linked_sales_order_id": trim_non_empty(req.linked_sales_order_id.as_deref()),
        "notes": trim_non_empty(req.notes.as_deref()),
        "movement_ids": movement_ids,
        "created_by": caller.actor.id,
    });

    let ev = EventEnvelope::new(
        company.clone(),
        Some(from_plant),
        &caller.actor.id,
        "ops-transfer",
        "ops_transfer_expedite",
        &transfer_id,
        "ops.transfer_expedited",
        sto_payload.clone(),
    );
    let appended = db.append(&[ev])?;
    let seq_num = appended.first().and_then(|e| e.seq).unwrap_or(0);

    let sto_row = StoRow {
        sto_id: transfer_id.clone(),
        company: company.clone(),
        supplying_plant: from_plant_str,
        receiving_plant: to_plant_str,
        part_id: part_id_str,
        qty_ordered_str: qty.normalize().to_string(),
        qty_in_transit_str: if should_dispatch {
            qty.normalize().to_string()
        } else {
            "0".to_string()
        },
        qty_received_str: "0".to_string(),
        due_date: Some(required_date.to_string()),
        status: status.to_string(),
        segment: None,
        payload_json: serde_json::to_string(&sto_payload).unwrap_or_else(|_| "{}".to_string()),
        updated_seq: seq_num,
        updated_at: Utc::now().to_rfc3339(),
    };
    db.upsert_sto(&sto_row)?;

    let movement_id = movement_ids.first().cloned();
    Ok(OpsOutcome::with_event(
        json!({
            "transfer_id": transfer_id,
            "sto": sto_row,
            "dispatched": should_dispatch,
            "dest_storage_location": resolved_dest_sloc.as_str(),
            "from_plant_available_stock": available_at_from.normalize().to_string(),
            "from_plant_remaining_stock": from_plant_remaining_stock.normalize().to_string(),
            "movement_id": movement_id,
            "movement_ids": movement_ids,
        }),
        json!({
            "kind": "ops.transfer_expedited",
            "company": company.as_str(),
            "transfer_id": transfer_id,
            "dispatched": should_dispatch,
            "actor": caller.actor.id,
        }),
    ))
}

/// Posts SAP `641` (`MovementType::StoShip`) moving supplying-plant unrestricted stock into
/// receiving-plant in-transit stock and updates the `proj_stos` projection row.
pub fn ship_transfer(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    transfer_id: &str,
    req: ShipTransferBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lcaller, &company, None, Permission::PostStock)?;

    let sto_id_trimmed = transfer_id.trim();
    let mut sto = db
        .get_sto(sto_id_trimmed)?
        .filter(|row| row.company == company)
        .ok_or_else(|| {
            OpsServiceError::NotFound(format!(
                "Stock Transfer Order '{sto_id_trimmed}' was not found."
            ))
        })?;

    let sup_plant = PlantId::new(&sto.supplying_plant);
    let recv_plant = PlantId::new(&sto.receiving_plant);
    let part_id = PartId::new(&sto.part_id);
    enforce_write(lcaller, &company, Some(&sup_plant), Permission::PostStock)?;

    let status_lower = sto.status.trim().to_ascii_lowercase();
    if matches!(status_lower.as_str(), "received" | "closed" | "cancelled") {
        return Err(OpsServiceError::Conflict(format!(
            "Stock Transfer Order '{}' is already '{}' and cannot be shipped.",
            sto.sto_id, sto.status
        )));
    }

    let remaining_unshipped = sto_remaining_unshipped(&sto);
    if remaining_unshipped <= Decimal::ZERO {
        return Err(OpsServiceError::Conflict(format!(
            "Stock Transfer Order '{}' has no remaining unshipped quantity to dispatch.",
            sto.sto_id
        )));
    }

    let ship_qty = match req.qty {
        Some(ref raw_qty) => raw_qty.parse("qty")?,
        None => remaining_unshipped,
    };
    if ship_qty <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "Ship quantity must be greater than zero.".into(),
        ));
    }
    if ship_qty > remaining_unshipped {
        return Err(OpsServiceError::Validation(format!(
            "Ship quantity ({}) exceeds remaining unshipped transfer quantity ({}) for '{}'.",
            ship_qty.normalize(),
            remaining_unshipped.normalize(),
            sto.sto_id
        )));
    }

    let today = Utc::now().date_naive();
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

    let ledger = StockLedger::project(db, &company)?;
    let source_sloc_hint = trim_non_empty(req.source_storage_location.as_deref());
    let mut source_positions: Vec<_> = ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == sup_plant
                && pos.key.part_id == part_id
                && pos.key.bucket == StockBucket::Unrestricted
                && pos.available() > Decimal::ZERO
                && source_sloc_hint
                    .as_deref()
                    .is_none_or(|sl| pos.key.storage_location.as_str() == sl)
        })
        .cloned()
        .collect();
    source_positions.sort_by(|a, b| {
        a.key
            .storage_location
            .cmp(&b.key.storage_location)
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });
    let available_at_sup: Decimal = source_positions.iter().map(|p| p.available()).sum();
    if available_at_sup < ship_qty {
        return Err(OpsServiceError::Validation(format!(
            "Supplying plant '{}' has only {} unrestricted available units of '{}' ready to ship (requested {}).",
            sup_plant.as_str(),
            available_at_sup.normalize(),
            part_id.as_str(),
            ship_qty.normalize()
        )));
    }

    let extra_payload: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    let dest_sloc = if let Some(explicit) = trim_non_empty(req.dest_storage_location.as_deref()) {
        StorageLocation::new(explicit)
    } else if let Some(sto_sloc) = extra_payload
        .get("dest_storage_location")
        .and_then(|v| v.as_str())
        .and_then(|s| trim_non_empty(Some(s)))
        && is_sto_dest_sloc_valid_for_plant(&ledger, &recv_plant, &sup_plant, &sto_sloc)
    {
        StorageLocation::new(sto_sloc)
    } else {
        resolve_plant_primary_storage_location(&ledger, &recv_plant, Some(&part_id))
    };

    let policy = build_tenant_ledger_policy(db, &company, "ops-transfer-ship")?;
    let mut movement_ids: Vec<String> = Vec::new();
    let mut journal_entry_ids: Vec<String> = Vec::new();
    let mut remaining = ship_qty;
    for pos in &source_positions {
        if remaining <= Decimal::ZERO {
            break;
        }
        let take = remaining.min(pos.available());
        if take <= Decimal::ZERO {
            continue;
        }
        let mut mvt = MovementRequest::sto_ship(
            company.clone(),
            sup_plant.clone(),
            pos.key.storage_location.clone(),
            recv_plant.clone(),
            dest_sloc.clone(),
            part_id.clone(),
            Qty::new(take, pos.base_unit),
            posting_date,
            format!("STO:{}", sto.sto_id),
        );
        mvt.order_id = Some(sto.sto_id.clone());
        mvt.lot_id = pos.key.lot_id.clone();
        mvt.serial_no = pos.key.serial_no.clone();
        mvt.reason = Some(format!(
            "Ship inter-plant transfer {} from {} to {}/{}",
            sto.sto_id,
            sup_plant.as_str(),
            recv_plant.as_str(),
            dest_sloc.as_str()
        ));
        let res = LedgerService::post_movement(db, caller.actor, &policy, mvt)?;
        movement_ids.push(res.stock_event_id.to_string());
        if let Some(ref je) = res.journal_entry {
            journal_entry_ids.push(je.id.clone());
        } else if let Some(jev) = res.journal_events.first() {
            journal_entry_ids.push(jev.id.to_string());
        }
        remaining -= take;
    }

    let ev = EventEnvelope::new(
        company.clone(),
        Some(sup_plant.clone()),
        &caller.actor.id,
        "ops-transfer-ship",
        "ops_transfer_expedite",
        &sto.sto_id,
        "ops.transfer_shipped",
        json!({
            "sto_id": sto.sto_id,
            "transfer_id": sto.sto_id,
            "company": company.as_str(),
            "supplying_plant": sup_plant.as_str(),
            "receiving_plant": recv_plant.as_str(),
            "dest_storage_location": dest_sloc.as_str(),
            "part_id": part_id.as_str(),
            "shipped_qty": ship_qty.normalize().to_string(),
            "posting_date": posting_date.to_string(),
            "movement_ids": movement_ids,
            "journal_entry_ids": journal_entry_ids,
        }),
    );
    let appended = db.append(&[ev])?;
    let seq_num = appended
        .first()
        .and_then(|e| e.seq)
        .unwrap_or(sto.updated_seq);

    apply_sto_ship_to_row(
        &mut sto,
        ship_qty,
        Some(dest_sloc.as_str()),
        &movement_ids,
        &caller.actor.id,
        seq_num,
    );
    db.upsert_sto(&sto)?;

    Ok(OpsOutcome::with_event(
        json!({
            "transfer": sto,
            "sto": sto,
            "movement_id": movement_ids.first().cloned(),
            "movement_ids": movement_ids,
            "journal_entry_id": journal_entry_ids.first().cloned(),
            "status": sto.status,
            "dest_storage_location": dest_sloc.as_str(),
            "shipped_qty": ship_qty.normalize().to_string(),
        }),
        json!({
            "kind": "ops.transfer_shipped",
            "company": company.as_str(),
            "transfer_id": sto.sto_id,
            "status": sto.status,
            "dest_storage_location": dest_sloc.as_str(),
            "shipped_qty": ship_qty.normalize().to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn receive_transfer(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    transfer_id: &str,
    req: ReceiveTransferBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write(lcaller, &company, None, Permission::PostStock)?;

    let sto_id_trimmed = transfer_id.trim();
    let mut sto = db
        .get_sto(sto_id_trimmed)?
        .filter(|row| row.company == company)
        .ok_or_else(|| {
            OpsServiceError::NotFound(format!(
                "Stock Transfer Order '{sto_id_trimmed}' was not found."
            ))
        })?;

    let recv_plant = PlantId::new(&sto.receiving_plant);
    let sup_plant = PlantId::new(&sto.supplying_plant);
    let part_id = PartId::new(&sto.part_id);
    enforce_write(lcaller, &company, Some(&recv_plant), Permission::PostStock)?;

    let status_lower = sto.status.trim().to_ascii_lowercase();
    if matches!(status_lower.as_str(), "received" | "closed" | "cancelled") {
        return Err(OpsServiceError::Conflict(format!(
            "Stock Transfer Order '{}' is already '{}' and cannot be received again.",
            sto.sto_id, sto.status
        )));
    }

    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let remaining_open = (qty_ordered - qty_received).max(Decimal::ZERO);
    if remaining_open <= Decimal::ZERO {
        return Err(OpsServiceError::Conflict(format!(
            "Stock Transfer Order '{}' has no remaining open quantity to receive.",
            sto.sto_id
        )));
    }
    let sto_in_transit = qty_in_transit.max(Decimal::ZERO).min(remaining_open);
    if sto_in_transit <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(format!(
            "Stock Transfer Order '{}' has no shipped in-transit quantity ready to receive. Ship the transfer first before posting receipt.",
            sto.sto_id
        )));
    }

    let receive_qty = match req.qty {
        Some(ref raw_qty) => raw_qty.parse("qty")?,
        None => sto_in_transit,
    };
    if receive_qty <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "Receive quantity must be greater than zero.".into(),
        ));
    }
    if receive_qty > remaining_open {
        return Err(OpsServiceError::Validation(format!(
            "Receive quantity ({}) exceeds remaining open transfer quantity ({}) for '{}'.",
            receive_qty.normalize(),
            remaining_open.normalize(),
            sto.sto_id
        )));
    }
    if receive_qty > sto_in_transit {
        return Err(OpsServiceError::Validation(format!(
            "Receive quantity ({}) exceeds in-transit quantity ({}) for Stock Transfer Order '{}'. Ship the remaining units first before posting receipt.",
            receive_qty.normalize(),
            sto_in_transit.normalize(),
            sto.sto_id
        )));
    }

    let today = Utc::now().date_naive();
    let posting_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

    let ledger = StockLedger::project(db, &company)?;
    let mut in_transit_positions: Vec<_> = ledger
        .positions()
        .filter(|pos| {
            pos.key.plant == recv_plant
                && pos.key.part_id == part_id
                && pos.key.bucket == StockBucket::InTransit
                && pos.on_hand > Decimal::ZERO
        })
        .cloned()
        .collect();
    in_transit_positions.sort_by(|a, b| {
        a.key
            .storage_location
            .cmp(&b.key.storage_location)
            .then(a.key.lot_id.cmp(&b.key.lot_id))
            .then(a.key.serial_no.cmp(&b.key.serial_no))
    });
    let available_in_transit: Decimal = in_transit_positions.iter().map(|p| p.on_hand).sum();
    if available_in_transit < receive_qty {
        return Err(OpsServiceError::Validation(format!(
            "Plant '{}' has only {} in-transit units of '{}' ready to receive (requested {}). Ship the transfer first before posting receipt.",
            recv_plant.as_str(),
            available_in_transit.normalize(),
            part_id.as_str(),
            receive_qty.normalize()
        )));
    }

    let extra_payload: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    let dest_sloc = if let Some(explicit) = trim_non_empty(req.storage_location.as_deref()) {
        StorageLocation::new(explicit)
    } else if let Some(sto_sloc) = extra_payload
        .get("dest_storage_location")
        .and_then(|v| v.as_str())
        .and_then(|s| trim_non_empty(Some(s)))
        && is_sto_dest_sloc_valid_for_plant(&ledger, &recv_plant, &sup_plant, &sto_sloc)
    {
        StorageLocation::new(sto_sloc)
    } else {
        resolve_plant_primary_storage_location(&ledger, &recv_plant, Some(&part_id))
    };

    let policy = build_tenant_ledger_policy(db, &company, "ops-transfer-receive")?;
    let mut movement_ids: Vec<String> = Vec::new();
    let mut journal_entry_ids: Vec<String> = Vec::new();
    let mut remaining = receive_qty;
    for pos in &in_transit_positions {
        if remaining <= Decimal::ZERO {
            break;
        }
        let take = remaining.min(pos.on_hand);
        if take <= Decimal::ZERO {
            continue;
        }
        let mut mvt = MovementRequest::sto_receive(
            company.clone(),
            recv_plant.clone(),
            dest_sloc.clone(),
            part_id.clone(),
            Qty::new(take, pos.base_unit),
            posting_date,
            format!("STO:{}", sto.sto_id),
        );
        mvt.source_plant = Some(pos.key.plant.clone());
        mvt.source_storage_location = Some(pos.key.storage_location.clone());
        mvt.order_id = Some(sto.sto_id.clone());
        mvt.lot_id = pos.key.lot_id.clone();
        mvt.serial_no = pos.key.serial_no.clone();
        mvt.reason = Some(format!(
            "Receive inter-plant transfer {} into {}",
            sto.sto_id,
            dest_sloc.as_str()
        ));
        let res = LedgerService::post_movement(db, caller.actor, &policy, mvt)?;
        movement_ids.push(res.stock_event_id.to_string());
        if let Some(ref je) = res.journal_entry {
            journal_entry_ids.push(je.id.clone());
        } else if let Some(jev) = res.journal_events.first() {
            journal_entry_ids.push(jev.id.to_string());
        }
        remaining -= take;
    }

    let ev = EventEnvelope::new(
        company.clone(),
        Some(recv_plant.clone()),
        &caller.actor.id,
        "ops-transfer-receive",
        "ops_transfer_expedite",
        &sto.sto_id,
        "ops.transfer_received",
        json!({
            "sto_id": sto.sto_id,
            "transfer_id": sto.sto_id,
            "company": company.as_str(),
            "receiving_plant": recv_plant.as_str(),
            "storage_location": dest_sloc.as_str(),
            "part_id": part_id.as_str(),
            "received_qty": receive_qty.normalize().to_string(),
            "posting_date": posting_date.to_string(),
            "movement_ids": movement_ids,
            "journal_entry_ids": journal_entry_ids,
        }),
    );
    let appended = db.append(&[ev])?;
    let seq_num = appended
        .first()
        .and_then(|e| e.seq)
        .unwrap_or(sto.updated_seq);

    apply_sto_receipt_to_row(
        &mut sto,
        receive_qty,
        Some(dest_sloc.as_str()),
        &movement_ids,
        &caller.actor.id,
        seq_num,
    );
    db.upsert_sto(&sto)?;

    Ok(OpsOutcome::with_event(
        json!({
            "transfer": sto,
            "sto": sto,
            "movement_id": movement_ids.first().cloned(),
            "movement_ids": movement_ids,
            "journal_entry_id": journal_entry_ids.first().cloned(),
            "status": sto.status,
            "storage_location": dest_sloc.as_str(),
            "received_qty": receive_qty.normalize().to_string(),
        }),
        json!({
            "kind": "ops.transfer_received",
            "company": company.as_str(),
            "transfer_id": sto.sto_id,
            "status": sto.status,
            "storage_location": dest_sloc.as_str(),
            "received_qty": receive_qty.normalize().to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, CompanyCode, Currency, Unit};
    use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore, PlantRecord, PostalAddress};
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    fn seed_sto_db(db: &TenantDb, co: &CompanyCode, actor: &Actor) {
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(
                tx,
                &CompanyRecord {
                    company_code: co.clone(),
                    legal_name: "Transfer Mfg".into(),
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
            for (pid, name) in [("P100", "Milwaukee Plant"), ("P200", "Stuttgart Plant")] {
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
            Ok(())
        })
        .expect("seed company");

        let policy = build_tenant_ledger_policy(db, co, "test").expect("policy");
        LedgerService::post_movement(
            db,
            actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                PlantId::new("P100"),
                StorageLocation::new("WH-MKE"),
                PartId::new("SHAFT-10"),
                Qty::new(Decimal::from(30), Unit::Ea),
                Decimal::from(12),
                d(2026, 12, 14),
                "PO-SEED-STO",
            ),
        )
        .expect("seed P100 stock");
    }

    #[test]
    fn receive_transfer_caps_to_specific_sto_in_transit_quantity() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };
        seed_sto_db(&db, &co, &actor);

        // STO-1: ordered 10, shipped only 4.
        let exp1 = expedite_transfer(
            &db,
            caller,
            ExpediteTransferBody {
                company: Some("US01".into()),
                from_plant_id: "P100".into(),
                to_plant_id: "P200".into(),
                part_id: "SHAFT-10".into(),
                qty: FlexDec::Int(10),
                required_date: Some("2026-12-20".into()),
                posting_date: Some("2026-12-14".into()),
                priority: None,
                linked_work_order_id: None,
                linked_sales_order_id: None,
                notes: None,
                storage_location: Some("WH-MKE".into()),
                dest_storage_location: Some("WH-STG".into()),
                dispatch_now: Some(false),
            },
        )
        .expect("create STO-1");
        let sto1_id = exp1.data["transfer_id"].as_str().unwrap().to_string();
        ship_transfer(
            &db,
            caller,
            &sto1_id,
            ShipTransferBody {
                company: Some("US01".into()),
                source_storage_location: Some("WH-MKE".into()),
                dest_storage_location: Some("WH-STG".into()),
                qty: Some(FlexDec::Int(4)),
                posting_date: Some("2026-12-14".into()),
            },
        )
        .expect("ship 4 on STO-1");

        // STO-2: ordered 10, dispatched all 10 immediately (same part/plants).
        let exp2 = expedite_transfer(
            &db,
            caller,
            ExpediteTransferBody {
                company: Some("US01".into()),
                from_plant_id: "P100".into(),
                to_plant_id: "P200".into(),
                part_id: "SHAFT-10".into(),
                qty: FlexDec::Int(10),
                required_date: Some("2026-12-20".into()),
                posting_date: Some("2026-12-14".into()),
                priority: None,
                linked_work_order_id: None,
                linked_sales_order_id: None,
                notes: None,
                storage_location: Some("WH-MKE".into()),
                dest_storage_location: Some("WH-STG".into()),
                dispatch_now: Some(true),
            },
        )
        .expect("create and dispatch STO-2");
        let sto2_id = exp2.data["transfer_id"].as_str().unwrap().to_string();

        // STO-3: ordered 5, unshipped (qty_in_transit = 0).
        let exp3 = expedite_transfer(
            &db,
            caller,
            ExpediteTransferBody {
                company: Some("US01".into()),
                from_plant_id: "P100".into(),
                to_plant_id: "P200".into(),
                part_id: "SHAFT-10".into(),
                qty: FlexDec::Int(5),
                required_date: Some("2026-12-20".into()),
                posting_date: Some("2026-12-14".into()),
                priority: None,
                linked_work_order_id: None,
                linked_sales_order_id: None,
                notes: None,
                storage_location: Some("WH-MKE".into()),
                dest_storage_location: Some("WH-STG".into()),
                dispatch_now: Some(false),
            },
        )
        .expect("create STO-3");
        let sto3_id = exp3.data["transfer_id"].as_str().unwrap().to_string();

        // Receiving 8 on STO-1 fails closed (422) even though P200 has 14 total in transit.
        let over_err = receive_transfer(
            &db,
            caller,
            &sto1_id,
            ReceiveTransferBody {
                company: Some("US01".into()),
                storage_location: Some("WH-STG".into()),
                qty: Some(FlexDec::Int(8)),
                posting_date: Some("2026-12-15".into()),
            },
        )
        .expect_err("over-receipt above STO-1 in-transit must fail");
        assert!(matches!(over_err, OpsServiceError::Validation(_)));

        // Receiving unshipped STO-3 fails closed (422) without touching STO-2's in-transit stock.
        let unshipped_err = receive_transfer(
            &db,
            caller,
            &sto3_id,
            ReceiveTransferBody {
                company: Some("US01".into()),
                storage_location: Some("WH-STG".into()),
                qty: Some(FlexDec::Int(2)),
                posting_date: Some("2026-12-15".into()),
            },
        )
        .expect_err("unshipped STO receipt must fail");
        assert!(matches!(unshipped_err, OpsServiceError::Validation(_)));

        // Default receipt on STO-1 receives only STO-1's 4 in-transit units.
        let rcv1 = receive_transfer(
            &db,
            caller,
            &sto1_id,
            ReceiveTransferBody {
                company: Some("US01".into()),
                storage_location: Some("WH-STG".into()),
                qty: None,
                posting_date: Some("2026-12-15".into()),
            },
        )
        .expect("receive STO-1 in-transit qty");
        assert_eq!(rcv1.data["received_qty"], "4");
        assert_eq!(rcv1.data["status"], "partially_received");

        // STO-2 still has all 10 of its own in-transit units available to receive.
        let rcv2 = receive_transfer(
            &db,
            caller,
            &sto2_id,
            ReceiveTransferBody {
                company: Some("US01".into()),
                storage_location: Some("WH-STG".into()),
                qty: Some(FlexDec::Int(10)),
                posting_date: Some("2026-12-15".into()),
            },
        )
        .expect("receive full STO-2");
        assert_eq!(rcv2.data["received_qty"], "10");
        assert_eq!(rcv2.data["status"], "received");
    }

    #[test]
    fn multi_plant_stock_includes_open_wo_supply_and_so_line_plant_overrides() {
        use bomcad_erp_core::{CustomerId, Revision};
        use bomcad_master::SalesOrderLineRecord;

        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let actor = Actor::system_admin("planner");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };
        seed_sto_db(&db, &co, &actor);

        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-OPEN-P200".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P200"),
                    item_id: PartId::new("PUMP-200"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(20),
                    qty_completed: Decimal::from(5),
                    qty_scrapped: Decimal::from(2),
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 12, 14),
                    due_date: d(2026, 12, 20),
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".into(),
                    is_rush: false,
                    components: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: "WO-DONE-P200".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P200"),
                    item_id: PartId::new("PUMP-200"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(10),
                    qty_completed: Decimal::from(10),
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 12, 1),
                    due_date: d(2026, 12, 5),
                    status: MasterWorkOrderStatus::Completed,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".into(),
                    is_rush: false,
                    components: Vec::new(),
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-OVR-1".into(),
                    company: co.clone(),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-1"),
                    customer_po: None,
                    order_date: d(2026, 12, 10),
                    requested_date: Some(d(2026, 12, 22)),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: MasterSalesOrderStatus::Confirmed,
                    lines: vec![
                        SalesOrderLineRecord {
                            line_no: 1,
                            item_id: PartId::new("PUMP-200"),
                            description: "Pump line routed to P200".into(),
                            qty_ordered: Decimal::from(10),
                            qty_shipped: Decimal::from(2),
                            unit: Unit::Ea,
                            unit_price: Decimal::from(250),
                            requested_date: Some(d(2026, 12, 22)),
                            wbs_id: None,
                            configuration_json: Some(json!({ "fulfillment_plant_id": "P200" })),
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                        SalesOrderLineRecord {
                            line_no: 2,
                            item_id: PartId::new("PUMP-200"),
                            description: "Pump line at header plant P100".into(),
                            qty_ordered: Decimal::from(4),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(250),
                            requested_date: Some(d(2026, 12, 22)),
                            wbs_id: None,
                            configuration_json: None,
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                    ],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed WO and SO");

        let res = get_multi_plant_stock(
            &db,
            caller,
            &MultiPlantStockQuery {
                company: Some("US01".into()),
                part_id: Some("PUMP-200".into()),
                shortages_only: None,
            },
        )
        .expect("multi plant stock");

        let part = res["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["part_id"] == "PUMP-200")
            .expect("PUMP-200 row");
        let by_plant = part["by_plant"].as_array().unwrap();
        let p100 = by_plant.iter().find(|p| p["plant_id"] == "P100").unwrap();
        let p200 = by_plant.iter().find(|p| p["plant_id"] == "P200").unwrap();

        assert_eq!(p100["open_wo_qty"], "0");
        assert_eq!(p100["open_demand_qty"], "4");
        assert_eq!(p100["net_atp"], "-4");

        // P200 has 20 - 5 - 2 = 13 open WO supply and 10 - 2 = 8 overridden SO demand -> net_atp 5.
        assert_eq!(p200["open_wo_qty"], "13");
        assert_eq!(p200["open_demand_qty"], "8");
        assert_eq!(p200["net_atp"], "5");
    }
}
