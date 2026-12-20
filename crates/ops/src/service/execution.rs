//! Shop-floor work-order execution: kitting, remnant returns, outside processing,
//! operation confirmations, completion, rescheduling, cancellation, and scrap-remake.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    EventFilter, EventId, EventStore, JournalEntry, LotId, PartId, Permission, PlantId, Qty,
    SerialNo, StorageLocation, Unit, WbsId,
};
use bomcad_ledger::inventory_service::{
    FlexDec, append_journal_entries_to_db, build_tenant_ledger_policy, enforce_write,
    enforce_write_any, parse_date_opt, resolve_company_code,
};
use bomcad_ledger::{
    LedgerPolicy, LedgerService, MovementRequest, MovementType, RemnantService,
    ReturnRemnantRequest, StockBucket, StockKey, StockLedger,
};
use bomcad_master::{
    ItemRecord, MasterStore, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

mod completion;
pub use completion::{CompleteWorkOrderBody, complete_work_order};
use super::materials::{KitStock, MaterialPlan};
use crate::service::hydration::{
    commit_staged_with_wo_sync, ensure_wo_in_ops, hydrate_ops_engine, lookup_wo_scope_readonly,
    sync_wo_to_master,
};
use crate::service::{
    OpsCaller, OpsOutcome, OpsServiceError, OpsServiceResult, PERMS_WO_PLAN_OR_RELEASE,
};
use crate::work_order::{
    KitIssueLine, OperationConfirmationInput, OutsideProcessReceiptInput, OutsideProcessSendInput,
    RemnantReturnInput, ScrapAndRemakeInput, WorkOrder, WorkOrderId,
};

fn default_sloc() -> String {
    "MAIN".to_string()
}

#[derive(Debug, Deserialize)]
pub struct KitLineInput {
    #[serde(alias = "part_id")]
    pub item_id: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub unit_cost: Option<FlexDec>,
}

#[derive(Debug, Default, Deserialize)]
pub struct KitWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default = "default_sloc")]
    pub storage_location: String,
    #[serde(default)]
    pub lines: Vec<KitLineInput>,
    #[serde(default)]
    pub expected_version: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct WorkOrderRemnantReturnBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub remnant_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(alias = "returned_length_in")]
    pub remaining_length_in: FlexDec,
    #[serde(default)]
    pub unit_cost_per_in: Option<FlexDec>,
    #[serde(default)]
    pub rack_location: Option<String>,
    #[serde(default)]
    pub return_date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OutsideProcessSendBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub op_seq: Option<u32>,
    pub vendor_id: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub transferred_wip_value: Option<FlexDec>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub po_id: Option<String>,
    #[serde(default)]
    pub process_spec: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct OutsideProcessReceiveBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub op_seq: Option<u32>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    pub qty: FlexDec,
    #[serde(default)]
    pub unit_charge: Option<FlexDec>,
    #[serde(default)]
    pub outside_service_cost: Option<FlexDec>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub cert_ref: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ConfirmWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default, alias = "op_seq")]
    pub seq: Option<u32>,
    #[serde(default)]
    pub actual_setup_minutes: Option<FlexDec>,
    #[serde(default)]
    pub actual_run_minutes: Option<FlexDec>,
    #[serde(default)]
    pub actual_labor_minutes: Option<FlexDec>,
    #[serde(default)]
    pub actual_machine_minutes: Option<FlexDec>,
    #[serde(default)]
    pub good_qty: Option<FlexDec>,
    #[serde(default)]
    pub scrap_qty: Option<FlexDec>,
    #[serde(default)]
    pub scrap_reason: Option<String>,
    #[serde(default)]
    pub scrap_category: Option<crate::ScrapCategory>,
    #[serde(default)]
    pub scrap_reason_code: Option<String>,
    #[serde(default)]
    pub confirmed_at: Option<String>,
    #[serde(default)]
    pub expected_version: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RescheduleWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub expected_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CancelWorkOrderBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ScrapRemakeBody {
    #[serde(default)]
    pub company: Option<String>,
    pub work_order_id: WorkOrderId,
    #[serde(flatten)]
    pub input: ScrapAndRemakeInput,
}

#[derive(Debug, Clone)]
struct PlannedKitSlice {
    bucket: StockBucket,
    storage_location: StorageLocation,
    lot_id: Option<LotId>,
    serial_no: Option<SerialNo>,
    qty_base: Decimal,
}

/// What a kit can still draw from one stock position: its free quantity, and when each of its
/// remaining layers arrived, oldest first.
#[derive(Debug, Clone)]
struct Shelf {
    available: Decimal,
    arrivals: Vec<(DateTime<Utc>, Decimal)>,
}

impl Shelf {
    fn draw(&mut self, mut qty: Decimal) {
        self.available -= qty;
        while qty > Decimal::ZERO && !self.arrivals.is_empty() {
            let layer = &mut self.arrivals[0];
            let used = qty.min(layer.1);
            layer.1 -= used;
            qty -= used;
            if layer.1 <= Decimal::ZERO {
                self.arrivals.remove(0);
            }
        }
    }
}

/// Every position's free stock at the plant, with its layers in the order they arrived.
fn plant_shelves(ledger: &StockLedger, plant: &PlantId) -> BTreeMap<StockKey, Shelf> {
    ledger
        .positions()
        .filter(|pos| pos.key.plant == *plant && pos.available() > Decimal::ZERO)
        .map(|pos| {
            let arrivals = pos.layers.iter()
                .filter(|layer| layer.remaining_qty > Decimal::ZERO)
                .map(|layer| (layer.received_at, layer.remaining_qty))
                .collect();
            (pos.key.clone(), Shelf { available: pos.available(), arrivals })
        })
        .collect()
}

/// Draws a kit quantity from one storage location oldest stock first, whether or not it carries a
/// lot, so the build is costed with what arrived first. Stock with no recorded arrival goes last.
fn try_take_kit_slices_at_sloc(
    shelves: &mut BTreeMap<StockKey, Shelf>,
    plant: &PlantId,
    part_id: &PartId,
    bucket: &StockBucket,
    sloc: &StorageLocation,
    lot_opt: Option<&LotId>,
    qty_base: Decimal,
) -> Option<Vec<PlannedKitSlice>> {
    let matching: Vec<StockKey> = shelves
        .iter()
        .filter(|(k, shelf)| {
            shelf.available > Decimal::ZERO
                && k.plant == *plant
                && k.part_id == *part_id
                && k.bucket == *bucket
                && k.storage_location == *sloc
                && lot_opt.is_none_or(|lot| k.lot_id.as_ref() == Some(lot))
        })
        .map(|(k, _)| k.clone())
        .collect();
    let total: Decimal = matching.iter().map(|k| shelves[k].available).sum();
    if matching.is_empty() || total < qty_base {
        return None;
    }

    let mut layers: Vec<(DateTime<Utc>, &StockKey, Decimal)> = Vec::new();
    for key in &matching {
        let shelf = &shelves[key];
        let recorded: Decimal = shelf.arrivals.iter().map(|(_, qty)| *qty).sum();
        layers.extend(shelf.arrivals.iter().map(|(at, qty)| (*at, key, *qty)));
        if shelf.available > recorded {
            layers.push((DateTime::<Utc>::MAX_UTC, key, shelf.available - recorded));
        }
    }
    layers.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));

    let mut drawn: Vec<(StockKey, Decimal)> = Vec::new();
    let mut rem = qty_base;
    for (_, key, layer_qty) in layers {
        if rem <= Decimal::ZERO {
            break;
        }
        let so_far = drawn.iter().find(|(k, _)| k == key).map_or(Decimal::ZERO, |(_, qty)| *qty);
        let take = rem.min(layer_qty).min(shelves[key].available - so_far);
        if take <= Decimal::ZERO {
            continue;
        }
        match drawn.iter_mut().find(|(k, _)| k == key) {
            Some((_, qty)) => *qty += take,
            None => drawn.push((key.clone(), take)),
        }
        rem -= take;
    }

    Some(drawn.into_iter().map(|(key, qty)| {
        if let Some(shelf) = shelves.get_mut(&key) {
            shelf.draw(qty);
        }
        PlannedKitSlice {
            bucket: bucket.clone(),
            storage_location: sloc.clone(),
            lot_id: key.lot_id,
            serial_no: key.serial_no,
            qty_base: qty,
        }
    }).collect())
}

fn best_stocked_sloc_for_part(
    shelves: &BTreeMap<StockKey, Shelf>,
    plant: &PlantId,
    part_id: &PartId,
    bucket: &StockBucket,
    lot_opt: Option<&LotId>,
) -> Option<(StorageLocation, Decimal)> {
    let mut by_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
    for (k, shelf) in shelves {
        let v = &shelf.available;
        if *v <= Decimal::ZERO
            || k.plant != *plant
            || k.part_id != *part_id
            || k.bucket != *bucket
            || lot_opt.is_some_and(|lot| k.lot_id.as_ref() != Some(lot))
        {
            continue;
        }
        let sloc = k.storage_location.as_str().trim();
        if sloc.is_empty() {
            continue;
        }
        *by_sloc.entry(sloc.to_string()).or_insert(Decimal::ZERO) += *v;
    }
    by_sloc
        .into_iter()
        .filter(|(_, qty)| *qty > Decimal::ZERO)
        .max_by(|(a_sloc, a_qty), (b_sloc, b_qty)| a_qty.cmp(b_qty).then_with(|| b_sloc.cmp(a_sloc)))
        .map(|(sloc, qty)| (StorageLocation::new(sloc), qty))
}

#[allow(clippy::too_many_arguments)]
fn plan_kit_line_slices(
    shelves: &mut BTreeMap<StockKey, Shelf>,
    stock: &KitStock,
    plant: &PlantId,
    wbs_id: Option<&WbsId>,
    part_id: &PartId,
    qty_base: Decimal,
    lot_opt: Option<&LotId>,
    requested_sloc: &StorageLocation,
    allow_auto_sloc: bool,
) -> OpsServiceResult<Vec<PlannedKitSlice>> {
    let mut candidate_buckets = Vec::with_capacity(2);
    if let Some(wbs) = wbs_id {
        candidate_buckets.push(StockBucket::ProjectQStock(wbs.clone()));
    }
    candidate_buckets.push(StockBucket::Unrestricted);

    for bucket in &candidate_buckets {
        if !stock.can_take(bucket, qty_base) {
            continue;
        }
        if let Some(slices) = try_take_kit_slices_at_sloc(
            shelves,
            plant,
            part_id,
            bucket,
            requested_sloc,
            lot_opt,
            qty_base,
        ) {
            return Ok(slices);
        }
        if allow_auto_sloc
            && let Some((best_sloc, _)) =
                best_stocked_sloc_for_part(shelves, plant, part_id, bucket, lot_opt)
            && best_sloc != *requested_sloc
            && let Some(slices) = try_take_kit_slices_at_sloc(
                shelves,
                plant,
                part_id,
                bucket,
                &best_sloc,
                lot_opt,
                qty_base,
            )
        {
            return Ok(slices);
        }
    }

    if let Some(first) = stock.first()
        && stock.available() < qty_base
    {
        return Err(OpsServiceError::Validation(format!(
            "{} has {} free at {}. Earlier work orders starting with {} have first claim. This kit needs {}.",
            part_id.as_str(), stock.available().normalize(), plant.as_str(), first, qty_base.normalize()
        )));
    }
    let avail_at_requested: Decimal = candidate_buckets
        .iter()
        .map(|b| {
            shelves
                .iter()
                .filter(|(k, shelf)| {
                    shelf.available > Decimal::ZERO
                        && k.plant == *plant
                        && k.part_id == *part_id
                        && k.bucket == *b
                        && k.storage_location == *requested_sloc
                        && lot_opt.is_none_or(|lot| k.lot_id.as_ref() == Some(lot))
                })
                .map(|(_, shelf)| shelf.available)
                .sum::<Decimal>()
        })
        .max()
        .unwrap_or(Decimal::ZERO);

    let best_in_plant = if allow_auto_sloc {
        candidate_buckets
            .iter()
            .filter_map(|b| best_stocked_sloc_for_part(shelves, plant, part_id, b, lot_opt))
            .max_by(|(a_sloc, a_qty), (b_sloc, b_qty)| {
                a_qty.cmp(b_qty).then_with(|| b_sloc.cmp(a_sloc))
            })
    } else {
        None
    };

    let detail = match best_in_plant {
        Some((sloc, qty)) if sloc != *requested_sloc => format!(
            "available at {}/{}={} (highest stocked warehouse {}: {})",
            plant.as_str(),
            requested_sloc.as_str(),
            avail_at_requested.normalize(),
            sloc.as_str(),
            qty.normalize(),
        ),
        _ => format!(
            "available at {}/{}={}",
            plant.as_str(),
            requested_sloc.as_str(),
            avail_at_requested.normalize(),
        ),
    };
    Err(OpsServiceError::Validation(format!(
        "insufficient available stock to kit '{}' (requested {}, {detail})",
        part_id.as_str(),
        qty_base.normalize(),
    )))
}

struct PlannedIssueTarget {
    part_id: PartId,
    qty: Decimal,
    lot_id: Option<LotId>,
    unit_cost: Option<Decimal>,
    unit: Unit,
    preferred_sloc: StorageLocation,
    allow_auto_sloc: bool,
}

struct PostedIssueBatch {
    stock_event_ids: Vec<EventId>,
    ledger_jes: Vec<JournalEntry>,
    kit_lines_for_ops: Vec<KitIssueLine>,
    issued_by_part: BTreeMap<PartId, Decimal>,
}

fn collect_remaining_wo_issue_targets(
    db: &TenantDb,
    order: &WorkOrder,
    master_wo_opt: Option<&WorkOrderRecord>,
    pre_master_issued: &BTreeMap<PartId, Decimal>,
    override_sloc: Option<(&StorageLocation, bool)>,
) -> OpsServiceResult<Vec<PlannedIssueTarget>> {
    let mut out = Vec::new();
    let mut seen_parts: BTreeSet<PartId> = BTreeSet::new();
    for r in &order.reservations {
        seen_parts.insert(r.part_id.clone());
        let already_issued = r
            .issued_qty
            .max(pre_master_issued.get(&r.part_id).copied().unwrap_or(Decimal::ZERO));
        if already_issued >= r.required_qty.value {
            continue;
        }
        let rem = (r.required_qty.value - already_issued).max(Decimal::ZERO);
        if rem > Decimal::ZERO {
            let (preferred_sloc, allow_auto_sloc) = match override_sloc {
                Some((sloc, auto)) => (sloc.clone(), auto),
                None => {
                    let s = r.storage_location.as_str().trim();
                    let loc = if s.is_empty() {
                        StorageLocation::new("MAIN")
                    } else {
                        StorageLocation::new(s)
                    };
                    (loc, true)
                }
            };
            out.push(PlannedIssueTarget {
                part_id: r.part_id.clone(),
                qty: rem,
                lot_id: None,
                unit_cost: Some(r.unit_standard_cost),
                unit: r.required_qty.unit,
                preferred_sloc,
                allow_auto_sloc,
            });
        }
    }
    if let Some(mwo) = master_wo_opt {
        let (fallback_sloc, fallback_auto) = override_sloc
            .map(|(s, a)| (s.clone(), a))
            .unwrap_or_else(|| (StorageLocation::new("MAIN"), true));
        for comp in &mwo.components {
            if !seen_parts.insert(comp.part_id.clone()) || comp.qty_issued >= comp.qty_required {
                continue;
            }
            let rem = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
            if rem > Decimal::ZERO {
                let std_cost = db.with_reader(|conn| {
                    Ok(MasterStore::get::<ItemRecord>(conn, comp.part_id.as_str())?
                        .map(|i| i.data.standard_unit_cost_6dp)
                        .filter(|c| *c > Decimal::ZERO))
                })?;
                out.push(PlannedIssueTarget {
                    part_id: comp.part_id.clone(),
                    qty: rem,
                    lot_id: None,
                    unit_cost: std_cost,
                    unit: comp.unit,
                    preferred_sloc: fallback_sloc.clone(),
                    allow_auto_sloc: fallback_auto,
                });
            }
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn post_wo_issue_movements(
    store: &dyn bomcad_erp_core::EventStore,
    ops: &crate::engine::OpsEngine,
    caller: OpsCaller<'_>,
    policy: &LedgerPolicy,
    order: &WorkOrder,
    wo_id_str: &str,
    posting_date: NaiveDate,
    ref_prefix: &str,
    reason: &str,
    targets: &[PlannedIssueTarget],
) -> OpsServiceResult<PostedIssueBatch> {
    let ledger = StockLedger::project(store, &order.company)?;
    let materials = MaterialPlan::new(Some(ops), &ledger, policy);
    let mut budgets = BTreeMap::new();
    let mut shelves = plant_shelves(&ledger, &order.plant);

    let mut planned_movements: Vec<(usize, Unit, Vec<PlannedKitSlice>)> =
        Vec::with_capacity(targets.len());
    for (idx, t) in targets.iter().enumerate() {
        let part_cfg = policy.part_config_for(&order.company, &t.part_id);
        let qty_base = part_cfg.to_base_qty(Qty::new(t.qty, t.unit))?;
        let stock = budgets.entry(t.part_id.clone()).or_insert_with(|| {
            materials.for_job(wo_id_str, &order.plant, &t.part_id, order.wbs_id.as_ref())
        });
        let slices = plan_kit_line_slices(
            &mut shelves,
            stock,
            &order.plant,
            order.wbs_id.as_ref(),
            &t.part_id,
            qty_base.value,
            t.lot_id.as_ref(),
            &t.preferred_sloc,
            t.allow_auto_sloc,
        )?;
        for slice in &slices {
            stock.take(&slice.bucket, slice.qty_base);
        }
        planned_movements.push((idx, part_cfg.base_unit, slices));
    }

    let mut stock_event_ids = Vec::new();
    let mut ledger_jes = Vec::new();
    let mut kit_lines_for_ops = Vec::new();
    let mut issued_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let res_parts: BTreeSet<PartId> = order
        .reservations
        .iter()
        .map(|r| r.part_id.clone())
        .collect();

    for (idx, base_unit, slices) in planned_movements {
        let t = &targets[idx];
        let single_slice = slices.len() == 1;
        let mut total_line_amt = Decimal::ZERO;

        for slice in slices {
            let mvt_qty = if single_slice {
                Qty::new(t.qty, t.unit)
            } else {
                Qty::new(slice.qty_base, base_unit)
            };
            let mvt = MovementRequest {
                movement_type: MovementType::GoodsIssueToOrder,
                company: order.company.clone(),
                plant: order.plant.clone(),
                storage_location: slice.storage_location,
                part_id: t.part_id.clone(),
                qty: mvt_qty,
                posting_date,
                occurred_at: None,
                bucket: slice.bucket,
                dest_plant: None,
                dest_storage_location: None,
                dest_bucket: None,
                unit_cost: t.unit_cost,
                currency: Some(order.currency),
                fx_rate: None,
                lot_id: slice.lot_id,
                serial_no: slice.serial_no,
                reference: format!("{ref_prefix}-{wo_id_str}"),
                order_id: Some(wo_id_str.to_string()),
                planned_qty: None,
                wbs_id: order.wbs_id.clone(),
                cost_center: None,
                partner_company: None,
                source_plant: None,
                source_storage_location: None,
                consume_reservation: false,
                reason: Some(reason.to_string()),
                git_commit: None,
                correlation_id: None,
                reverses_event_id: None,
                service_fee_total: None,
                dest_inventory_class: None,
                target_layer_id: None,
            };
            let posted = LedgerService::post_movement(store, caller.actor, policy, mvt)?;
            stock_event_ids.push(posted.stock_event_id);
            total_line_amt += posted.total_value.amount;
            if let Some(je) = posted.journal_entry {
                ledger_jes.push(je);
            }
        }

        let resolved_uc = if t.qty > Decimal::ZERO && total_line_amt > Decimal::ZERO {
            Some((total_line_amt / t.qty).round_dp(6))
        } else {
            t.unit_cost
        };
        if res_parts.contains(&t.part_id) {
            kit_lines_for_ops.push(KitIssueLine {
                part_id: t.part_id.clone(),
                qty: t.qty,
                actual_unit_cost: resolved_uc,
            });
        }
        *issued_by_part.entry(t.part_id.clone()).or_insert(Decimal::ZERO) += t.qty;
    }

    Ok(PostedIssueBatch {
        stock_event_ids,
        ledger_jes,
        kit_lines_for_ops,
        issued_by_part,
    })
}

pub fn kit_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: KitWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let (mut ops, wo_version) =
        crate::service::snapshot::hydrate_ops_engine_snapshot(db, &company, "ops-kit", wo_id_str)?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(lcaller, &scope_company, scope_plant.as_ref(), Permission::PostStock)?;
    ops.require_quality_release(&wo_id)?;
    let had_wo = ops.work_order(&wo_id).is_some();
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    let wo_version = crate::service::snapshot::refresh_wo_version_if_backfilled(
        db, &company, wo_id_str, had_wo, wo_version,
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let issue_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let policy = build_tenant_ledger_policy(db, &order.company, "ops-kit")?;
    let master_wo_opt: Option<WorkOrderRecord> =
        db.with_reader(|conn| Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id_str)?.map(|s| s.data)))?;
    let pre_master_issued: BTreeMap<PartId, Decimal> = master_wo_opt
        .as_ref()
        .map(|m| {
            m.components
                .iter()
                .map(|c| (c.part_id.clone(), c.qty_issued))
                .collect()
        })
        .unwrap_or_default();

    let req_sloc_trimmed = req.storage_location.trim();
    let allow_auto_sloc =
        req_sloc_trimmed.is_empty() || req_sloc_trimmed.eq_ignore_ascii_case("MAIN");
    let requested_sloc = if req_sloc_trimmed.is_empty() {
        StorageLocation::new("MAIN")
    } else {
        StorageLocation::new(req_sloc_trimmed)
    };

    let had_any_components = !order.reservations.is_empty()
        || master_wo_opt
            .as_ref()
            .is_some_and(|m| !m.components.is_empty());
    let targets: Vec<PlannedIssueTarget> = if !req.lines.is_empty() {
        let mut out = Vec::with_capacity(req.lines.len());
        for l in req.lines {
            let pid = PartId::new(l.item_id.trim());
            let q = l.qty.parse("qty")?;
            if q <= Decimal::ZERO {
                continue;
            }
            let uc = match l.unit_cost {
                Some(v) => Some(v.parse("unit_cost")?),
                None => None,
            };
            let unit = policy.part_config_for(&order.company, &pid).base_unit;
            out.push(PlannedIssueTarget {
                part_id: pid,
                qty: q,
                lot_id: l.lot_id.map(LotId::new),
                unit_cost: uc,
                unit,
                preferred_sloc: requested_sloc.clone(),
                allow_auto_sloc,
            });
        }
        out
    } else {
        collect_remaining_wo_issue_targets(
            db,
            &order,
            master_wo_opt.as_ref(),
            &pre_master_issued,
            Some((&requested_sloc, allow_auto_sloc)),
        )?
    };

    if targets.is_empty() {
        let msg = if had_any_components {
            format!("All components on work order '{wo_id_str}' have already been kitted.")
        } else {
            format!("Work order '{wo_id_str}' has no BOM components or explicit kit lines to issue.")
        };
        return Err(OpsServiceError::Validation(msg));
    }
    if ops.is_order_cancelled(&wo_id) {
        return Err(OpsServiceError::Validation(format!(
            "Work order {wo_id_str} was cancelled. You can’t issue components to it."
        )));
    }
    order
        .require_released("issuing components")
        .map_err(OpsServiceError::Validation)?;

    if let Some(exp) = req.expected_version
        && exp != wo_version
    {
        return Err(OpsServiceError::Erp(
            bomcad_erp_core::ErpError::ConcurrencyConflict {
                aggregate: format!("wo:{wo_id_str}"),
                expected: exp,
                actual: wo_version,
            },
        ));
    }
    let staging = bomcad_erp_core::StagingEventStore::new(db);
    let batch = post_wo_issue_movements(
        &staging,
        &ops,
        caller,
        &policy,
        &order,
        wo_id_str,
        issue_date,
        "KIT",
        &format!("Kit issue to WO {wo_id_str}"),
        &targets,
    )?;

    let final_order = if !batch.kit_lines_for_ops.is_empty() {
        let out = ops.issue_kit(
            &staging,
            caller.actor,
            &wo_id,
            issue_date,
            Some(batch.kit_lines_for_ops),
        )?;
        staging.record_expected("wo", wo_id_str, wo_version)?;
        commit_staged_with_wo_sync(
            db,
            staging,
            &ops,
            &out.order,
            Some((&pre_master_issued, &batch.issued_by_part)),
        )?;
        out.order
    } else {
        staging.record_expected("wo", wo_id_str, wo_version)?;
        let issued_val: Decimal = batch
            .ledger_jes
            .iter()
            .flat_map(|je| je.lines.iter())
            .filter(|l| l.account.as_str() == "1310")
            .map(|l| l.debit)
            .sum();
        let (staged_events, expected_map) = staging.into_parts()?;
        let checks: Vec<(&str, &str, u64)> = expected_map
            .iter()
            .map(|((kind, id), ver)| (kind.as_str(), id.as_str(), *ver))
            .collect();
        db.with_writer_tx(|tx| {
            if !staged_events.is_empty() {
                TenantDb::append_expected_in_tx(tx, &checks, &staged_events)?;
            }
            if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id_str)? {
                stored.data.actual_material_cost += issued_val;
                if matches!(
                    stored.data.status,
                    MasterWorkOrderStatus::Planned | MasterWorkOrderStatus::Released
                ) {
                    stored.data.status = MasterWorkOrderStatus::InProgress;
                }
                for comp in &mut stored.data.components {
                    if let Some(issued_qty) = batch.issued_by_part.get(&comp.part_id) {
                        let expected_qty = pre_master_issued
                            .get(&comp.part_id)
                            .copied()
                            .unwrap_or(Decimal::ZERO)
                            + *issued_qty;
                        if expected_qty > comp.qty_issued {
                            comp.qty_issued = expected_qty;
                        }
                    }
                }
                MasterStore::update(tx, &stored.data, stored.version)?;
            }
            Ok(())
        })?;
        order
    };

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": final_order,
            "stock_event_ids": batch.stock_event_ids,
            "journal_entries": batch.ledger_jes,
        }),
        json!({
            "kind": "wo.kitted",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "stock_event_count": batch.stock_event_ids.len(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn remnant_return(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: WorkOrderRemnantReturnBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-remnant")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let returned_len = req.remaining_length_in.parse("remaining_length_in")?;
    if returned_len <= Decimal::ZERO {
        return Err(OpsServiceError::Validation(
            "remaining_length_in must be positive".into(),
        ));
    }
    let return_date = parse_date_opt(req.return_date.as_deref(), "return_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let unit_cost_override = match req.unit_cost_per_in {
        Some(v) => Some(v.parse("unit_cost_per_in")?),
        None => None,
    };

    let resolved_remnant_id = if let Some(rid) = req
        .remnant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(rid.to_string())
    } else {
        let cut_events = db.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("remnant".to_string()),
            event_type: Some("stock.remnant_cut".to_string()),
            ..Default::default()
        })?;
        cut_events.into_iter().rev().find_map(|ev| {
            (ev.payload.get("order_id").and_then(Value::as_str) == Some(wo_id_str))
                .then(|| {
                    ev.payload
                        .get("remnant_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .flatten()
        })
    };

    let mut remnant_result_json = Value::Null;
    let mut posted_gl_via_remnant = false;
    let mut part_for_ops = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new)
        .unwrap_or_else(|| order.part_id.clone());
    let mut ops_unit_cost = unit_cost_override;
    let mut remnant_lot_ref = resolved_remnant_id.clone();

    if let Some(ref rid) = resolved_remnant_id {
        let rem_res = RemnantService::return_remnant(
            db,
            caller.actor,
            "ops-remnant",
            ReturnRemnantRequest {
                company: order.company.clone(),
                remnant_id: rid.clone(),
                order_id: wo_id_str.to_string(),
                returned_length_in: returned_len,
                unit_cost_per_in_override: unit_cost_override,
                posting_date: return_date,
                reference: format!("REM-RET-{wo_id_str}"),
                wbs_id: order.wbs_id.clone(),
                rack_location_override: req.rack_location.clone(),
            },
        )?;
        posted_gl_via_remnant = true;
        part_for_ops = rem_res.remnant.part_id.clone();
        ops_unit_cost = Some(rem_res.remnant.unit_cost_per_in);
        remnant_lot_ref = Some(rem_res.remnant.remnant_id.clone());
        remnant_result_json = json!({
            "remnant": rem_res.remnant,
            "returned_length_in": rem_res.returned_length_in.to_string(),
            "credit_value": rem_res.credit_value,
            "journal_entry": rem_res.journal_entry,
        });
    }

    let ops_out = ops.record_remnant_return(
        db,
        caller.actor,
        &wo_id,
        RemnantReturnInput {
            part_id: part_for_ops,
            remnant_lot_id: remnant_lot_ref,
            returned_qty: Qty::new(returned_len, Unit::In),
            unit_cost: ops_unit_cost,
            return_date,
            note: req.notes,
        },
    )?;

    if !posted_gl_via_remnant {
        append_journal_entries_to_db(
            db,
            &caller.actor.id,
            "ops-remnant",
            Some(&ops_out.order.plant),
            &ops_out.journal_entries,
        )?;
    }
    sync_wo_to_master(db, &ops, &ops_out.order);

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": ops_out.order,
            "remnant_return": remnant_result_json,
            "journal_entries": if posted_gl_via_remnant { Vec::new() } else { ops_out.journal_entries },
        }),
        json!({
            "kind": "wo.remnant_returned",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "returned_length_in": returned_len.to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn outside_process_send(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: OutsideProcessSendBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-sub")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    ops.require_quality_release(&wo_id)?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, req.op_seq)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let qty = req.qty.parse("qty")?;
    let sent_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let op_seq = req.op_seq.unwrap_or_else(|| {
        ops.routing(&order.routing_id)
            .and_then(|r| r.operations.last().map(|o| o.seq))
            .unwrap_or(10)
    });
    let wip_val = match req.transferred_wip_value {
        Some(v) => v.parse("transferred_wip_value")?,
        None => {
            if order.wip_functional_balance > Decimal::ZERO && order.planned_qty.value > Decimal::ZERO
            {
                ((order.wip_functional_balance / order.planned_qty.value) * qty).round_dp(2)
            } else {
                Decimal::ZERO
            }
        }
    };

    let staging = bomcad_erp_core::StagingEventStore::new(db);
    let out = ops.send_to_outside_process(
        &staging,
        caller.actor,
        OutsideProcessSendInput {
            work_order_id: wo_id,
            seq: op_seq,
            vendor_id: req.vendor_id.trim().to_string(),
            qty,
            transferred_wip_value: wip_val,
            sent_date,
            po_ref: req.po_id.clone(),
            process_spec: req.process_spec.clone(),
        },
    )?;

    append_journal_entries_to_db(
        &staging,
        &caller.actor.id,
        "ops-sub",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    commit_staged_with_wo_sync(db, staging, &ops, &out.order, None)?;

    Ok(OpsOutcome::with_event(
        json!({
            "sap_code": "541",
            "work_order": out.order,
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.outside_process_sent",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "vendor_id": req.vendor_id,
            "sap_code": "541",
            "actor": caller.actor.id,
        }),
    ))
}

pub fn outside_process_receive(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: OutsideProcessReceiveBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-sub")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, req.op_seq)?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let qty = req.qty.parse("qty")?;
    let received_date = parse_date_opt(req.posting_date.as_deref(), "posting_date")?
        .unwrap_or_else(|| Utc::now().date_naive());
    let prior = ops.outside_process_records(&wo_id).to_vec();
    let op_seq = req
        .op_seq
        .or_else(|| prior.last().map(|r| r.seq))
        .unwrap_or(10);
    let vendor_id = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| prior.last().map(|r| r.vendor_id.clone()))
        .ok_or_else(|| {
            OpsServiceError::Validation("vendor_id is required for outside-process receive".into())
        })?;

    let service_cost = if let Some(tot) = req.outside_service_cost {
        tot.parse("outside_service_cost")?
    } else if let Some(uc) = req.unit_charge {
        (uc.parse("unit_charge")? * qty).round_dp(2)
    } else {
        Decimal::ZERO
    };

    let staging = bomcad_erp_core::StagingEventStore::new(db);
    let out = ops.receive_from_outside_process(
        &staging,
        caller.actor,
        OutsideProcessReceiptInput {
            work_order_id: wo_id,
            seq: op_seq,
            vendor_id: vendor_id.clone(),
            qty_received: qty,
            outside_service_cost: service_cost,
            release_wip_at_subcontractor: None,
            received_date,
            cert_ref: req.cert_ref,
            vendor_invoice_ref: None,
        },
    )?;

    append_journal_entries_to_db(
        &staging,
        &caller.actor.id,
        "ops-sub",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    let (staged_events, expected_versions) = staging.into_parts()?;
    let checks: Vec<(&str, &str, u64)> = expected_versions
        .iter()
        .map(|((kind, id), ver)| (kind.as_str(), id.as_str(), *ver))
        .collect();
    db.with_writer_tx(|tx| {
        if !staged_events.is_empty() {
            TenantDb::append_expected_in_tx(tx, &checks, &staged_events)?;
        }
        crate::service::hydration::sync_wo_to_master_in_tx(tx, &ops, &out.order)?;
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id_str)? {
            stored.data.actual_outside_cost += service_cost;
            MasterStore::update(tx, &stored.data, stored.version)?;
        }
        Ok(())
    })?;

    Ok(OpsOutcome::with_event(
        json!({
            "sap_code": "101-SUB",
            "work_order": out.order,
            "outside_service_cost": service_cost.to_string(),
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.outside_process_received",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "vendor_id": vendor_id,
            "sap_code": "101-SUB",
            "actor": caller.actor.id,
        }),
    ))
}

pub fn confirm_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: ConfirmWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let (mut ops, wo_version) = crate::service::snapshot::hydrate_ops_engine_snapshot(
        db, &company, "ops-confirm", wo_id_str,
    )?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write(lcaller, &scope_company, scope_plant.as_ref(), Permission::PostStock)?;
    ops.require_quality_release(&wo_id)?;
    let had_wo = ops.work_order(&wo_id).is_some();
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, req.seq)?;
    let wo_version = crate::service::snapshot::refresh_wo_version_if_backfilled(
        db, &company, wo_id_str, had_wo, wo_version,
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let seq = req.seq.unwrap_or_else(|| {
        ops.routing(&order.routing_id)
            .and_then(|r| r.operations.first().map(|o| o.seq))
            .unwrap_or(10)
    });
    let setup_min = match req.actual_setup_minutes {
        Some(v) => v.parse("actual_setup_minutes")?,
        None => Decimal::ZERO,
    };
    let run_min = match req.actual_run_minutes {
        Some(v) => v.parse("actual_run_minutes")?,
        None => Decimal::ZERO,
    };
    let labor_min = match req.actual_labor_minutes {
        Some(v) => v.parse("actual_labor_minutes")?,
        None => setup_min + run_min,
    };
    let machine_min = match req.actual_machine_minutes {
        Some(v) => v.parse("actual_machine_minutes")?,
        None => run_min,
    };
    let good_qty = match req.good_qty {
        Some(v) => v.parse("good_qty")?,
        None => (order.planned_qty.value - order.completed_qty).max(Decimal::ZERO),
    };
    let scrap_qty = match req.scrap_qty {
        Some(v) => v.parse("scrap_qty")?,
        None => Decimal::ZERO,
    };
    let confirmed_at = parse_date_opt(req.confirmed_at.as_deref(), "confirmed_at")?
        .unwrap_or_else(|| Utc::now().date_naive());
    crate::service::snapshot::check_open_period_for_ops(db, &order.company, confirmed_at)?;
    if labor_min > Decimal::ZERO || machine_min > Decimal::ZERO {
        crate::service::snapshot::require_approved_work_center_for_costing(
            db, &order.company, &ops, &order.routing_id, seq,
        )?;
    }
    if let Some(exp) = req.expected_version
        && exp != wo_version
    {
        return Err(OpsServiceError::Erp(
            bomcad_erp_core::ErpError::ConcurrencyConflict {
                aggregate: format!("wo:{wo_id_str}"),
                expected: exp,
                actual: wo_version,
            },
        ));
    }
    let staging = bomcad_erp_core::StagingEventStore::new(db);
    let out = ops.confirm_operation(
        &staging,
        caller.actor,
        &wo_id,
        OperationConfirmationInput {
            seq,
            actual_setup_minutes: setup_min,
            actual_run_minutes: run_min,
            actual_labor_minutes: labor_min,
            actual_machine_minutes: machine_min,
            good_qty,
            scrap_qty,
            scrap_reason: req.scrap_reason,
            scrap_category: req.scrap_category,
            scrap_reason_code: req.scrap_reason_code,
            confirmed_at,
        },
    )?;

    append_journal_entries_to_db(
        &staging,
        &caller.actor.id,
        "ops-confirm",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;
    staging.record_expected("wo", &wo_id_str, wo_version)?;
    commit_staged_with_wo_sync(db, staging, &ops, &out.order, None)?;

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": out.order,
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.operation_confirmed",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "seq": seq,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn reschedule_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: RescheduleWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-resched")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write_any(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write_any(
        lcaller,
        &order.company,
        Some(&order.plant),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;

    let new_due = parse_date_opt(
        req.due_date.as_deref().or(req.expected_date.as_deref()),
        "due_date",
    )?
    .unwrap_or(order.planned_due);
    let new_start = parse_date_opt(req.start_date.as_deref(), "start_date")?
        .unwrap_or_else(|| order.planned_start.min(new_due));
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Rescheduled via API")
        .to_string();

    let out = ops.reschedule_work_order(db, caller.actor, &wo_id, new_start, new_due, reason)?;
    sync_wo_to_master(db, &ops, &out.order);

    Ok(OpsOutcome::with_event(
        json!({ "work_order": out.order }),
        json!({
            "kind": "wo.rescheduled",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "start_date": new_start.to_string(),
            "due_date": new_due.to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

pub fn cancel_work_order(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    wo_id_str: &str,
    req: CancelWorkOrderBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let wo_id = WorkOrderId::new(wo_id_str);

    let mut ops = hydrate_ops_engine(db, &company, "ops-cancel")?;
    let (scope_company, scope_plant) = lookup_wo_scope_readonly(db, &ops, &company, &wo_id)?;
    enforce_write_any(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;
    let order = ensure_wo_in_ops(db, &mut ops, caller.actor, &company, &wo_id, None)?;
    enforce_write_any(
        lcaller,
        &order.company,
        Some(&order.plant),
        PERMS_WO_PLAN_OR_RELEASE,
    )?;

    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancelled via API")
        .to_string();
    let out = ops.cancel_work_order(db, caller.actor, &wo_id, Utc::now().date_naive(), reason)?;
    sync_wo_to_master(db, &ops, &out.order);

    Ok(OpsOutcome::with_event(
        json!({ "work_order": out.order }),
        json!({
            "kind": "wo.cancelled",
            "company": company.as_str(),
            "work_order_id": wo_id_str,
            "actor": caller.actor.id,
        }),
    ))
}

pub fn scrap_remake(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    req: ScrapRemakeBody,
) -> OpsServiceResult<OpsOutcome> {
    let lcaller = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;

    let mut ops = hydrate_ops_engine(db, &company, "ops-scrap")?;
    let (scope_company, scope_plant) =
        lookup_wo_scope_readonly(db, &ops, &company, &req.work_order_id)?;
    enforce_write(
        lcaller,
        &scope_company,
        scope_plant.as_ref(),
        Permission::PostStock,
    )?;
    let order = ensure_wo_in_ops(
        db,
        &mut ops,
        caller.actor,
        &company,
        &req.work_order_id,
        Some(req.input.seq),
    )?;
    enforce_write(
        lcaller,
        &order.company,
        Some(&order.plant),
        Permission::PostStock,
    )?;

    let mut fixed_materials = BTreeMap::new();
    if let Some(job) = db.with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, req.work_order_id.as_str()))? {
        for component in job.data.components {
            *fixed_materials.entry(component.part_id).or_insert(Decimal::ZERO) += component.qty_fixed;
        }
    }
    let staging = bomcad_erp_core::StagingEventStore::new(db);
    let out = ops.record_scrap_and_remake(
        &staging,
        caller.actor,
        &req.work_order_id,
        &fixed_materials,
        req.input,
    )?;

    append_journal_entries_to_db(
        &staging,
        &caller.actor.id,
        "ops-scrap",
        Some(&out.order.plant),
        &out.journal_entries,
    )?;

    let (staged_events, expected_versions) = staging.into_parts()?;
    let checks: Vec<(&str, &str, u64)> = expected_versions
        .iter()
        .map(|((kind, id), ver)| (kind.as_str(), id.as_str(), *ver))
        .collect();
    db.with_writer_tx(|tx| {
        if !staged_events.is_empty() {
            TenantDb::append_expected_in_tx(tx, &checks, &staged_events)?;
        }
        if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, out.order.id.as_str())? {
            stored.data.qty_scrapped = out.order.scrapped_qty;
            stored.data.qty_remake = out.summary.qty_remake;
            stored.data.actual_scrap_cost += out.record.accrued_wip_written_off;
            MasterStore::update(tx, &stored.data, stored.version)?;
        }
        Ok(())
    })?;

    Ok(OpsOutcome::with_event(
        json!({
            "work_order": out.order,
            "record": out.record,
            "summary": out.summary,
            "journal_entries": out.journal_entries,
            "event_ids": out.events.iter().map(|e| e.id).collect::<Vec<_>>(),
        }),
        json!({
            "kind": "wo.scrapped_with_remake",
            "company": out.order.company.as_str(),
            "work_order_id": out.order.id.as_str(),
            "scrap_qty": out.record.scrap_qty.to_string(),
            "qty_remake": out.summary.qty_remake.to_string(),
            "actor": caller.actor.id,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Actor, CompanyCode, Currency, Revision};
    use bomcad_master::{
        BusinessProfile, CompanyRecord, ItemKind, WorkOrderComponentRecord,
    };
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).expect("valid test date")
    }

    #[test]
    fn a_kit_draws_the_oldest_stock_first_whether_or_not_it_has_a_lot() {
        let plant = PlantId::new("P1");
        let part = PartId::new("PCB");
        let main = StorageLocation::new("MAIN");
        let key = |lot: Option<&str>| StockKey::new(
            CompanyCode::new("US01"), plant.clone(), main.clone(), part.clone(),
            StockBucket::Unrestricted, lot.map(LotId::new), None,
        );
        let at = |day: u32| d(2026, 12, day).and_hms_opt(12, 0, 0).expect("noon").and_utc();
        let shelf = |layers: &[(u32, i64)]| Shelf {
            available: layers.iter().map(|(_, qty)| Decimal::from(*qty)).sum(),
            arrivals: layers.iter().map(|(day, qty)| (at(*day), Decimal::from(*qty))).collect(),
        };
        let kit = |shelves: &mut BTreeMap<StockKey, Shelf>, qty: i64| {
            try_take_kit_slices_at_sloc(shelves, &plant, &part, &StockBucket::Unrestricted, &main, None, Decimal::from(qty))
                .expect("enough stock")
                .into_iter()
                .map(|slice| (slice.lot_id.map(|lot| lot.as_str().to_string()), slice.qty_base))
                .collect::<Vec<_>>()
        };
        let lot = |name: &str, qty: i64| (Some(name.to_string()), Decimal::from(qty));
        let loose = |qty: i64| (None, Decimal::from(qty));

        let mut received_later = BTreeMap::from([(key(None), shelf(&[(17, 37)])), (key(Some("LOT-PCBA-2601")), shelf(&[(1, 18)]))]);
        assert_eq!(kit(&mut received_later, 40), vec![lot("LOT-PCBA-2601", 18), loose(22)]);
        assert_eq!(received_later[&key(None)].available, Decimal::from(15));
        assert_eq!(kit(&mut received_later, 5), vec![loose(5)]);

        let mut interleaved = BTreeMap::from([(key(None), shelf(&[(1, 5), (20, 10)])), (key(Some("HEAT-88")), shelf(&[(10, 8)]))]);
        assert_eq!(kit(&mut interleaved, 15), vec![loose(7), lot("HEAT-88", 8)]);
    }

    fn seed_company_and_wo(
        db: &TenantDb,
        co: &CompanyCode,
        plant: &PlantId,
        wo_id: &str,
        components: Vec<WorkOrderComponentRecord>,
    ) {
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            if MasterStore::get::<CompanyRecord>(tx, co.as_str())?.is_none() {
                MasterStore::create(
                    tx,
                    &CompanyRecord {
                        company_code: co.clone(),
                        legal_name: "Test Mfg".into(),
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
            }
            for comp in &components {
                if MasterStore::get::<ItemRecord>(tx, comp.part_id.as_str())?.is_none() {
                    MasterStore::create(
                        tx,
                        &ItemRecord {
                            id: comp.part_id.clone(),
                            company: co.clone(),
                            sku: comp.part_id.as_str().to_string(),
                            name: comp.description.clone(),
                            description: String::new(),
                            kind: ItemKind::Purchased,
                            base_unit: comp.unit,
                            uom_conversions: Vec::new(),
                            standard_unit_cost_6dp: Decimal::from(5),
                            default_sell_price: Decimal::from(10),
                            revenue_account: None,
                            cogs_account: None,
                            inventory_account: None,
                            service_tax_category: None,
                            cad_part_id: None,
                            cad_file: None,
                            cad_digest: None,
                            min_remaining_shelf_life_days: None,
                            total_shelf_life_days: None,
                            valuation_method: None,
                            plant_mrp: BTreeMap::new(),
                            revision: Some(Revision::new("A")),
                            material_status: None,
                            purchasing_group: None,
                            procurement_type: None,
                        },
                    )?;
                }
            }
            MasterStore::create(
                tx,
                &WorkOrderRecord {
                    id: wo_id.to_string(),
                    company: co.clone(),
                    plant_id: plant.clone(),
                    item_id: PartId::new("ASM-DRIVE"),
                    revision: Revision::new("A"),
                    qty_ordered: Decimal::from(5),
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: None,
                    wbs_id: None,
                    bom_id: None,
                    routing_id: None,
                    start_date: d(2026, 12, 14),
                    due_date: d(2026, 12, 23),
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
                    components,
                    ownership: bomcad_master::ExecutionOwnership::Native,
                },
            )?;
            Ok(())
        })
        .expect("seed company and WO");
    }

    #[test]
    fn kit_work_order_resolves_stocked_warehouse_when_main_is_empty() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };

        seed_company_and_wo(
            &db,
            &co,
            &p100,
            "WO-KIT-AUTO",
            vec![WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: PartId::new("COMP-BOLT"),
                description: "Bolt".into(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            }],
        );

        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                p100.clone(),
                StorageLocation::new("WH-MKE"),
                PartId::new("COMP-BOLT"),
                Qty::new(Decimal::from(25), Unit::Ea),
                Decimal::from(5),
                d(2026, 12, 14),
                "PO-SEED-1",
            ),
        )
        .expect("seed WH-MKE");

        let out = kit_work_order(
            &db,
            caller,
            "WO-KIT-AUTO",
            KitWorkOrderBody {
                company: Some("US01".into()),
                posting_date: Some("2026-12-14".into()),
                storage_location: "MAIN".into(),
                lines: Vec::new(),
                expected_version: None,
            },
        )
        .expect("kit should auto-resolve WH-MKE");

        assert_eq!(out.data["stock_event_ids"].as_array().unwrap().len(), 1);
        let ledger = StockLedger::project(&db, &co).expect("project ledger");
        let wh_key = StockKey::new(
            co,
            p100,
            StorageLocation::new("WH-MKE"),
            PartId::new("COMP-BOLT"),
            StockBucket::Unrestricted,
            None,
            None,
        );
        assert_eq!(ledger.position(&wh_key).unwrap().on_hand, Decimal::from(15));
    }

    #[test]
    fn kit_work_order_fails_closed_without_partial_ledger_or_phantom_wip() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p200 = PlantId::new("P200");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };

        seed_company_and_wo(
            &db,
            &co,
            &p200,
            "WO-KIT-SHORT",
            vec![
                WorkOrderComponentRecord {
                    qty_fixed: Decimal::ZERO,
                    part_id: PartId::new("COMP-IN-STOCK"),
                    description: "Available Part".into(),
                    qty_required: Decimal::from(5),
                    qty_issued: Decimal::ZERO,
                    unit: Unit::Ea,
                },
                WorkOrderComponentRecord {
                    qty_fixed: Decimal::ZERO,
                    part_id: PartId::new("COMP-MISSING"),
                    description: "Short Part".into(),
                    qty_required: Decimal::from(8),
                    qty_issued: Decimal::ZERO,
                    unit: Unit::Ea,
                },
            ],
        );

        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                p200.clone(),
                StorageLocation::new("WH-STG"),
                PartId::new("COMP-IN-STOCK"),
                Qty::new(Decimal::from(20), Unit::Ea),
                Decimal::from(4),
                d(2026, 12, 14),
                "PO-SEED-2",
            ),
        )
        .expect("seed WH-STG");

        let err = kit_work_order(
            &db,
            caller,
            "WO-KIT-SHORT",
            KitWorkOrderBody {
                company: Some("US01".into()),
                posting_date: Some("2026-12-14".into()),
                storage_location: "MAIN".into(),
                lines: Vec::new(),
                expected_version: None,
            },
        )
        .expect_err("short component must fail closed");
        assert!(matches!(err, OpsServiceError::Validation(_)), "got {err:?}");

        let ledger = StockLedger::project(&db, &co).expect("project ledger");
        let wh_key = StockKey::new(
            co.clone(),
            p200,
            StorageLocation::new("WH-STG"),
            PartId::new("COMP-IN-STOCK"),
            StockBucket::Unrestricted,
            None,
            None,
        );
        assert_eq!(
            ledger.position(&wh_key).unwrap().on_hand,
            Decimal::from(20),
            "first line stock remains untouched when second line fails"
        );

        let ops = hydrate_ops_engine(&db, &co, "verify").expect("hydrate ops");
        let wo = ops
            .work_order(&WorkOrderId::new("WO-KIT-SHORT"))
            .expect("wo in ops");
        assert_eq!(wo.wip_material_cost, Decimal::ZERO);
        assert!(wo.reservations.iter().all(|r| r.issued_qty == Decimal::ZERO));
    }

    #[test]
    fn kit_work_order_rolls_back_stock_and_wip_when_wo_kitted_write_fails() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let co = CompanyCode::new("US01");
        let p100 = PlantId::new("P100");
        let actor = Actor::system_admin("tester");
        let caller = OpsCaller {
            actor: &actor,
            is_agent: false,
        };

        seed_company_and_wo(
            &db,
            &co,
            &p100,
            "WO-KIT-FAULT",
            vec![WorkOrderComponentRecord {
                qty_fixed: Decimal::ZERO,
                part_id: PartId::new("COMP-BOLT"),
                description: "M8 Hex Bolt".into(),
                qty_required: Decimal::from(10),
                qty_issued: Decimal::ZERO,
                unit: Unit::Ea,
            }],
        );
        let policy = build_tenant_ledger_policy(&db, &co, "test").expect("policy");
        LedgerService::post_movement(
            &db,
            &actor,
            &policy,
            MovementRequest::goods_receipt_po(
                co.clone(),
                p100.clone(),
                StorageLocation::new("WH-MKE"),
                PartId::new("COMP-BOLT"),
                Qty::new(Decimal::from(25), Unit::Ea),
                Decimal::from(5),
                d(2026, 12, 14),
                "PO-SEED-FAULT",
            ),
        )
        .expect("seed stock");

        db.with_writer_tx(|tx| {
            tx.execute_batch(
                "CREATE TRIGGER fail_wo_kitted BEFORE INSERT ON events
                 WHEN NEW.event_type = 'wo.kitted'
                 BEGIN SELECT RAISE(ABORT, 'injected wo.kitted failure'); END;",
            )?;
            Ok(())
        })
        .expect("install fault trigger");

        let err = kit_work_order(
            &db,
            caller,
            "WO-KIT-FAULT",
            KitWorkOrderBody {
                company: Some("US01".into()),
                posting_date: Some("2026-12-14".into()),
                storage_location: "MAIN".into(),
                lines: Vec::new(),
                expected_version: None,
            },
        )
        .expect_err("injected wo.kitted abort must fail the entire kit");
        assert!(format!("{err:?}").contains("injected wo.kitted failure"));

        let wh_key = StockKey::new(
            co.clone(),
            p100.clone(),
            StorageLocation::new("WH-MKE"),
            PartId::new("COMP-BOLT"),
            StockBucket::Unrestricted,
            None,
            None,
        );
        let ledger_after_fault = StockLedger::project(&db, &co).expect("project after fault");
        assert_eq!(
            ledger_after_fault.position(&wh_key).unwrap().on_hand,
            Decimal::from(25),
            "stock must remain untouched when wo.kitted fails"
        );
        let ops_after_fault = hydrate_ops_engine(&db, &co, "verify").expect("hydrate");
        let wo_fault = ops_after_fault
            .work_order(&WorkOrderId::new("WO-KIT-FAULT"))
            .expect("wo");
        assert_eq!(wo_fault.wip_material_cost, Decimal::ZERO);
        assert_eq!(wo_fault.reservations[0].issued_qty, Decimal::ZERO);

        db.with_writer_tx(|tx| {
            tx.execute_batch("DROP TRIGGER fail_wo_kitted;")?;
            Ok(())
        })
        .expect("drop fault trigger");

        kit_work_order(
            &db,
            caller,
            "WO-KIT-FAULT",
            KitWorkOrderBody {
                company: Some("US01".into()),
                posting_date: Some("2026-12-14".into()),
                storage_location: "MAIN".into(),
                lines: Vec::new(),
                expected_version: None,
            },
        )
        .expect("retry after fault succeeds cleanly");

        let ledger_after_retry = StockLedger::project(&db, &co).expect("project after retry");
        assert_eq!(
            ledger_after_retry.position(&wh_key).unwrap().on_hand,
            Decimal::from(15),
            "retry must issue 10 bolts exactly once (25 -> 15)"
        );
        let ops_after_retry = hydrate_ops_engine(&db, &co, "verify").expect("hydrate");
        let wo_retry = ops_after_retry
            .work_order(&WorkOrderId::new("WO-KIT-FAULT"))
            .expect("wo");
        assert_eq!(wo_retry.wip_material_cost, Decimal::from(50));
        assert_eq!(wo_retry.reservations[0].issued_qty, Decimal::from(10));
    }
}
