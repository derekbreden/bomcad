//! Multi-plant stock visibility matrix and inter-plant Stock Transfer Order (STO) execution.

mod posting;
mod route;
pub use route::TransferRoute;

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::calendar::business_date;
use bomcad_erp_core::{
    Actor, CompanyCode, EventEnvelope, EventStore, PartId, Permission, PlantId, Qty,
    StorageLocation,
};
use bomcad_ledger::inventory_service::{
    FlexDec, apply_sto_receipt_to_row, apply_sto_ship_to_row, build_tenant_ledger_policy,
    enforce_read, enforce_write, enforce_write_any, is_sto_dest_sloc_valid_for_plant,
    list_all_master, parse_date_opt, resolve_company_code, resolve_plant_primary_storage_location,
    sto_remaining_unshipped, trim_non_empty,
};
use bomcad_ledger::{LedgerService, MovementRequest, StockBucket, StockLedger};
use bomcad_master::{
    CustomerRecord, ItemKind, ItemRecord, PlannedOrderKind, PlannedOrderRecord, PlannedOrderStatus,
    PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::{StoRow, TenantDb};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{OpsEngine, WorkOrderId};

use super::hydration::{is_non_stock_po_line_category, map_ops_wo_status_to_master};
use super::{OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult, PERMS_EXPEDITE_TRANSFER};

#[derive(Debug, Default, Deserialize)]
pub struct MultiPlantStockQuery {
    pub utc_offset_minutes: Option<i16>,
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
    pub outbound: Decimal,
    pub inbound: Decimal,
    sales_demand: Decimal,
    customer_orders: BTreeMap<(String, String, Option<NaiveDate>), Decimal>,
    firm_transfers: BTreeMap<String, Decimal>,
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

    pub fn available_for_sale(&self, usable: Decimal) -> Decimal {
        (usable - self.open_demand_qty - self.safety_stock)
            .max(Decimal::ZERO)
            .min(self.transferable())
    }

    pub fn production_demand(&self) -> Decimal {
        self.open_demand_qty - self.sales_demand - self.outbound
    }

    pub fn check_transfer(
        &self,
        plant: &str,
        part: &str,
        qty: Decimal,
        own_order: Decimal,
    ) -> Result<(), String> {
        let spare = (self.after_commitments() + own_order).max(Decimal::ZERO);
        if qty <= Decimal::ZERO || qty > spare {
            return Err(format!(
                "{plant} can send {} of {part}. Of {} on hand, {} are reserved or committed and {} are safety stock.",
                spare.normalize(),
                self.unrestricted.normalize(),
                (self.reserved + self.open_demand_qty - own_order).normalize(),
                self.safety_stock.normalize(),
            ));
        }
        Ok(())
    }

    fn projected(&self) -> Decimal {
        self.after_commitments()
            + self.in_transit()
            + self.inbound
            + self.open_po_qty
            + self.open_wo_qty
    }
}

pub struct PlantStockReport {
    pub plant_names: BTreeMap<String, String>,
    pub active_transfers: Vec<Value>,
    plants: Vec<PlantRecord>,
    items: BTreeMap<String, ItemRecord>,
    part_ids: BTreeSet<String>,
    metrics: BTreeMap<(String, String), PlantStock>,
}

impl PlantStockReport {
    pub fn route(&self, part: &str, from: &str, to: &str, day: NaiveDate) -> TransferRoute {
        TransferRoute::new(&self.plants, self.items.get(part), from, to, day)
    }

    pub fn check_request(
        &self,
        part: &str,
        (from, to): (&str, &str),
        qty: Decimal,
        day: NaiveDate,
        requested: Option<NaiveDate>,
        planned_order: Option<&str>,
    ) -> Result<NaiveDate, String> {
        for plant in [from, to] {
            if !self.plants.iter().any(|p| p.plant_id.as_str() == plant) {
                return Err(format!("Plant '{plant}' was not found in this company."));
            }
        }
        let stock = self.stock(part, from);
        let own = planned_order
            .and_then(|id| stock.firm_transfers.get(id).copied())
            .unwrap_or_default();
        stock.check_transfer(from, part, qty, own)?;
        self.route(part, from, to, day).delivery(day, requested)
    }

    pub fn commitments(&self) -> impl Iterator<Item = (&str, &str, &PlantStock)> {
        self.metrics
            .iter()
            .map(|((part, plant), stock)| (part.as_str(), plant.as_str(), stock))
    }

    pub fn stock(&self, part: &str, plant: &str) -> PlantStock {
        self.metrics
            .get(&(part.into(), plant.into()))
            .cloned()
            .unwrap_or_default()
    }
}

#[derive(Debug, Deserialize)]
pub struct ExpediteTransferBody {
    pub utc_offset_minutes: Option<i16>,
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
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "from_storage_location", alias = "storage_location")]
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
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(
        default,
        alias = "dest_storage_location",
        alias = "to_storage_location"
    )]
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
    let mut part_ids: BTreeSet<String> = BTreeSet::new();
    let mut metrics: BTreeMap<(String, String), PlantStock> = BTreeMap::new();
    for item in &items {
        let pid = item.id.as_str().to_string();
        if part_filter.as_deref().is_none_or(|f| f == pid) {
            for (plant, cfg) in &item.plant_mrp {
                metrics
                    .entry((pid.clone(), plant.clone()))
                    .or_default()
                    .safety_stock = cfg.safety_stock.max(Decimal::ZERO);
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
        if !actor.can_access_scope(&pos.key.company, Some(&pos.key.plant)) {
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

    for plan in list_all_master::<PlannedOrderRecord>(db, company)? {
        if !plan.firmed
            || plan.status != PlannedOrderStatus::Firmed
            || plan.kind != PlannedOrderKind::Transfer
            || plan.converted_ref.is_some()
            || part_filter
                .as_deref()
                .is_some_and(|f| f != plan.part_id.as_str())
        {
            continue;
        }
        let Some(source) = plan.source_plant.filter(|s| s != &plan.plant_id) else {
            continue;
        };
        let part = plan.part_id.as_str().to_string();
        let qty = plan.qty.max(Decimal::ZERO);
        part_ids.insert(part.clone());
        if actor.can_access_scope(company, Some(&source)) {
            let stock = metrics
                .entry((part.clone(), source.to_string()))
                .or_default();
            stock.open_demand_qty += qty;
            stock.outbound += qty;
            stock.firm_transfers.insert(plan.id, qty);
        }
        if actor.can_access_scope(company, Some(&plan.plant_id)) {
            metrics
                .entry((part, plan.plant_id.to_string()))
                .or_default()
                .inbound += qty;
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
            rec_entry.inbound += unshipped;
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
            sup_entry.outbound += unshipped;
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
                .map(|o| ops_replay.received_qty(&o.id).max(wo.qty_completed))
                .unwrap_or(wo.qty_completed);
            let qty_scrapped = ops_wo_opt
                .map(|o| o.scrapped_qty.max(wo.qty_scrapped))
                .unwrap_or(wo.qty_scrapped);
            let open_wo = crate::work_order::remaining_output(
                wo.qty_ordered, qty_completed, qty_scrapped, wo.qty_remake,
            );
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
            let open_wo = crate::work_order::remaining_output(
                ops_wo.planned_qty.value, ops_replay.received_qty(&ops_wo.id),
                ops_wo.scrapped_qty, ops_replay.qty_remake(&ops_wo.id),
            );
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
            let stock = metrics.entry((pid, pl_id)).or_default();
            stock.open_demand_qty += open_qty;
            stock.sales_demand += open_qty;
            if actor.can_access_scope(company, Some(&so.plant_id)) {
                let key = (
                    so.id.clone(),
                    so.customer_id.to_string(),
                    line.requested_date.or(so.requested_date),
                );
                *stock.customer_orders.entry(key).or_default() += open_qty;
            }
        }
    }

    let items = items.into_iter().map(|i| (i.id.to_string(), i)).collect();
    Ok(PlantStockReport {
        plants: plant_records,
        plant_names,
        active_transfers,
        items,
        part_ids,
        metrics,
    })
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
    let today = business_date(Utc::now(), query.utc_offset_minutes);
    let PlantStockReport {
        plant_names,
        items,
        part_ids,
        ..
    } = &report;
    let plants_json: Vec<Value> = plant_names
        .iter()
        .map(|(plant_id, name)| json!({ "plant_id": plant_id, "name": name }))
        .collect();

    let customers: BTreeMap<_, _> = list_all_master::<CustomerRecord>(db, &company)?
        .into_iter()
        .map(|customer| (customer.id.to_string(), customer.name))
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
                "transfer_out_qty": m.outbound.normalize().to_string(),
                "transfer_in_qty": m.inbound.normalize().to_string(),
                "open_wo_qty": m.open_wo_qty.normalize().to_string(),
                "open_demand_qty": m.open_demand_qty.normalize().to_string(),
                "customer_orders": m.customer_orders.iter().map(|((order, customer, requested), qty)| {
                    json!({
                        "order_id": order,
                        "customer": customers.get(customer).unwrap_or(customer),
                        "requested_date": requested,
                        "quantity": qty.normalize().to_string(),
                    })
                }).collect::<Vec<_>>(),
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
            surpluses.sort_by_cached_key(|(from, _)| {
                report.route(pid, from, to_plant_id, today).arrival(today)
            });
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
                let route = report.route(pid, from_plant_id, to_plant_id, today);
                transfer_recommendations.push(json!({
                    "earliest_arrival": route.arrival(today),
                    "ship_date": route.dispatch(today),
                    "from_plant_id": from_plant_id,
                    "to_plant_id": to_plant_id,
                    "transferable_qty": transferable_snapshot.normalize().to_string(),
                    "shortage_qty": shortage_qty.normalize().to_string(),
                    "suggested_transfer_qty": suggested.normalize().to_string(),
                }));
            }
        }

        let name = items.get(pid).map(|item| &item.name).unwrap_or(pid);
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

/// Check a proposed transfer against the stock and commitments used to approve it.
pub fn save_transfer(
    tx: &rusqlite::Transaction<'_>,
    event: EventEnvelope,
    row: StoRow,
    expected_seq: Option<u64>,
) -> bomcad_erp_core::ErpResult<StoRow> {
    use bomcad_erp_core::ErpError;
    if let Some(expected) = expected_seq {
        let actual = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| {
            r.get::<_, u64>(0)
        })?;
        if actual != expected {
            return Err(ErpError::ConcurrencyConflict {
                aggregate: row.sto_id.clone(),
                expected,
                actual,
            });
        }
    }
    if TenantDb::get_sto_in_tx(tx, &row.sto_id)?.is_some() {
        return Err(ErpError::Validation(format!(
            "Transfer {} already exists.",
            row.sto_id
        )));
    }
    record_transfer(tx, event, row)
}

fn record_transfer(
    tx: &rusqlite::Transaction<'_>,
    event: EventEnvelope,
    mut row: StoRow,
) -> bomcad_erp_core::ErpResult<StoRow> {
    use bomcad_erp_core::ErpError;
    row.updated_seq = TenantDb::append_events_in_tx(tx, &[event])?
        .first()
        .and_then(|event| event.seq)
        .ok_or_else(|| ErpError::Validation("Could not save the transfer.".into()))?;
    TenantDb::upsert_sto_in_tx(tx, &row)?;
    Ok(row)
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
        return Err(OpsServiceError::Validation(
            "Choose a part to transfer.".into(),
        ));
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
    enforce_write_any(
        lcaller,
        &company,
        Some(&from_plant),
        PERMS_EXPEDITE_TRANSFER,
    )?;
    enforce_write_any(lcaller, &company, Some(&to_plant), PERMS_EXPEDITE_TRANSFER)?;

    let should_dispatch = req.dispatch_now.unwrap_or(false);
    if should_dispatch && (caller.is_agent || !caller.actor.has_permission(Permission::PostStock)) {
        return Err(OpsServiceError::Forbidden(
            "Ask the warehouse to ship this transfer. Your account can request stock but cannot ship it.".into(),
        ));
    }
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let posting_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);
    let seq = db.next_sequence(&format!("STO-EXP-{}", company.as_str()))?;
    let transfer_id = format!("STO-EXP-{seq:04}");
    posting::post(
        db,
        posting::Action::New {
            dispatch: should_dispatch,
        },
        |staged| {
            let report = plant_stock_report(db, caller.actor, &company, Some(part_id_str.clone()))?;
            let route = report.route(&part_id_str, &from_plant_str, &to_plant_str, today);
            let required_date = report
                .check_request(
                    &part_id_str,
                    (&from_plant_str, &to_plant_str),
                    qty,
                    today.max(posting_date),
                    parse_date_opt(req.required_date.as_deref(), "required_date")?,
                    None,
                )
                .map_err(OpsServiceError::Validation)?;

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

            if qty > available_at_from {
                return Err(OpsServiceError::Validation(format!(
                    "Only {} units of {part_id_str} are available at the selected source location.",
                    available_at_from.normalize()
                )));
            }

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
                    let mut mvt = MovementRequest::sto_ship(
                        company.clone(),
                        from_plant.clone(),
                        pos.key.storage_location.clone(),
                        to_plant.clone(),
                        resolved_dest_sloc.clone(),
                        part_id.clone(),
                        Qty::new(take, pos.base_unit),
                        posting_date,
                        format!("STO:{transfer_id}"),
                    );
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.order_id = Some(transfer_id.clone());
                    mvt.reason = Some(trim_non_empty(req.notes.as_deref()).unwrap_or_else(|| {
                        format!("Expedite transfer {transfer_id} ({priority})")
                    }));
                    let res = LedgerService::post_movement(staged, caller.actor, &policy, mvt)?;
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
                "start_date": if should_dispatch { posting_date } else { route.ship_by(required_date) },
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
                Some(from_plant.clone()),
                &caller.actor.id,
                "ops-transfer",
                "ops_transfer_expedite",
                &transfer_id,
                "ops.transfer_expedited",
                sto_payload.clone(),
            );
            let sto_row = StoRow {
                sto_id: transfer_id.clone(),
                company: company.clone(),
                supplying_plant: from_plant_str.clone(),
                receiving_plant: to_plant_str.clone(),
                part_id: part_id_str.clone(),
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
                payload_json: serde_json::to_string(&sto_payload)
                    .unwrap_or_else(|_| "{}".to_string()),
                updated_seq: 0,
                updated_at: Utc::now().to_rfc3339(),
            };

            let movement_id = movement_ids.first().cloned();
            let outcome = OpsOutcome::with_event(
                json!({
                    "transfer_id": transfer_id,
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
            );
            Ok((ev, sto_row, outcome))
        },
    )
}

/// Posts SAP `641` (`MovementType::StoShip`) moving supplying-plant unrestricted stock into
/// receiving-plant in-transit stock and updates the `proj_stos` projection row.
pub fn ship_transfer(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    transfer_id: &str,
    req: ShipTransferBody,
) -> OpsServiceResult<OpsOutcome> {
    posting::update(
        db,
        caller,
        req.company.as_deref(),
        transfer_id,
        |sto, staged| prepare_shipment(db, caller, sto, &req, staged),
    )
}

fn prepare_shipment(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    mut sto: StoRow,
    req: &ShipTransferBody,
    staged: &dyn EventStore,
) -> OpsServiceResult<posting::Posting> {
    let lcaller = caller.as_ledger_caller();
    let company = sto.company.clone();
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

    let report = plant_stock_report(db, caller.actor, &company, Some(sto.part_id.clone()))?;
    report
        .stock(&sto.part_id, &sto.supplying_plant)
        .check_transfer(
            &sto.supplying_plant,
            &sto.part_id,
            ship_qty,
            remaining_unshipped,
        )
        .map_err(OpsServiceError::Validation)?;
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let posting_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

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
        let res = LedgerService::post_movement(staged, caller.actor, &policy, mvt)?;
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
    apply_sto_ship_to_row(
        &mut sto,
        ship_qty,
        Some(dest_sloc.as_str()),
        &movement_ids,
        &caller.actor.id,
        0,
    );

    let outcome = OpsOutcome::with_event(
        json!({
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
    );
    Ok((ev, sto, outcome))
}

pub fn receive_transfer(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    transfer_id: &str,
    req: ReceiveTransferBody,
) -> OpsServiceResult<OpsOutcome> {
    posting::update(
        db,
        caller,
        req.company.as_deref(),
        transfer_id,
        |sto, staged| prepare_receipt(db, caller, sto, &req, staged),
    )
}

fn prepare_receipt(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    mut sto: StoRow,
    req: &ReceiveTransferBody,
    staged: &dyn EventStore,
) -> OpsServiceResult<posting::Posting> {
    let lcaller = caller.as_ledger_caller();
    let company = sto.company.clone();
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

    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let posting_date =
        parse_date_opt(req.posting_date.as_deref(), "posting_date")?.unwrap_or(today);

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
        let res = LedgerService::post_movement(staged, caller.actor, &policy, mvt)?;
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
    apply_sto_receipt_to_row(
        &mut sto,
        receive_qty,
        Some(dest_sloc.as_str()),
        &movement_ids,
        &caller.actor.id,
        0,
    );

    let outcome = OpsOutcome::with_event(
        json!({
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
    );
    Ok((ev, sto, outcome))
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
                utc_offset_minutes: None,
                company: Some("US01".into()),
                from_plant_id: "P100".into(),
                to_plant_id: "P200".into(),
                part_id: "SHAFT-10".into(),
                qty: FlexDec::Int(10),
                required_date: None,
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
                utc_offset_minutes: None,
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
                utc_offset_minutes: None,
                company: Some("US01".into()),
                from_plant_id: "P100".into(),
                to_plant_id: "P200".into(),
                part_id: "SHAFT-10".into(),
                qty: FlexDec::Int(10),
                required_date: None,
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
                utc_offset_minutes: None,
                company: Some("US01".into()),
                from_plant_id: "P100".into(),
                to_plant_id: "P200".into(),
                part_id: "SHAFT-10".into(),
                qty: FlexDec::Int(5),
                required_date: None,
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
                utc_offset_minutes: None,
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
                utc_offset_minutes: None,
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
                utc_offset_minutes: None,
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
                utc_offset_minutes: None,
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
                    ownership: bomcad_master::ExecutionOwnership::Native,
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
                    ownership: bomcad_master::ExecutionOwnership::Native,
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
                utc_offset_minutes: None,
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
        assert_eq!(p100["customer_orders"][0]["quantity"], "4");
        assert_eq!(
            p200["customer_orders"],
            json!([{
                "order_id":"SO-OVR-1", "customer":"CUST-1",
                "requested_date":"2026-12-22", "quantity":"8"
            }])
        );
        assert_eq!(p200["net_atp"], "5");
    }
}
