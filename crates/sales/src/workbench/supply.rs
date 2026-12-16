//! Each open commitment draws from one plant's free stock and dated receipts, in ship-date order.

use std::collections::BTreeMap;

use bomcad_erp_core::{PartId, PlantId, WbsId};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{SalesOrderLineRecord, SalesOrderRecord, SalesOrderStatus, WorkOrderRecord};
use bomcad_mrp::{ScheduledReceipt, SupplySource};
use chrono::NaiveDate;
use rust_decimal::Decimal;

use super::effective_line_plant;
use super::production::{ExpectedReceipt, expected_output};

type Location = (PlantId, Option<WbsId>);
type ByLocation = BTreeMap<Location, Pool>;

#[derive(Default)]
pub(super) struct Supply(BTreeMap<PartId, ByLocation>);

#[derive(Clone, Default)]
struct Pool {
    on_hand: Decimal,
    free: Decimal,
    unmet: Decimal,
    taken: Decimal,
    checked: Decimal,
    receipts: Vec<Incoming>,
}

#[derive(Clone)]
struct Incoming {
    receipt: ScheduledReceipt,
    order_id: Option<String>,
    taken: Decimal,
    checked: Decimal,
}

#[derive(Clone, Default)]
pub(super) struct Coverage {
    pub on_hand: Decimal,
    pub available: Decimal,
    pub taken: Decimal,
    pub other_plants: Decimal,
    pub expected: Vec<ExpectedReceipt>,
}

pub(super) type OrderCoverage = BTreeMap<String, BTreeMap<u32, Coverage>>;

struct Demand<'a> {
    order: &'a SalesOrderRecord,
    line: &'a SalesOrderLineRecord,
    location: Location,
    due: NaiveDate,
    source_orders: Vec<&'a str>,
}

impl Demand<'_> {
    fn can_use(&self, source: &str) -> bool {
        self.order.id == source || self.source_orders.contains(&source)
    }

    fn priority(&self) -> (NaiveDate, NaiveDate, &str, u32) {
        (
            self.due,
            self.order.order_date,
            &self.order.id,
            self.line.line_no,
        )
    }

    fn qty(&self) -> Decimal {
        (self.line.qty_ordered - self.line.qty_shipped).max(Decimal::ZERO)
    }
}

// A split moves the demand, not the work order. Trace the original line so only
// this customer's backorders can draw against the remaining scheduled output.
fn production_sources<'a>(
    orders: &BTreeMap<&str, &'a SalesOrderRecord>,
    mut order: &'a SalesOrderRecord,
    mut line: &'a SalesOrderLineRecord,
) -> Vec<&'a str> {
    let mut sources = Vec::new();
    while let Some(fields) = line.configuration_json.as_ref() {
        let Some(parent_id) = fields["parent_order_id"].as_str() else {
            break;
        };
        let Some(parent) = orders.get(parent_id).copied() else {
            break;
        };
        if fields["is_backorder_split"] != true
            || parent.company != order.company
            || parent.customer_id != order.customer_id
            || parent.status == SalesOrderStatus::Cancelled
            || !order
                .id
                .strip_prefix(parent_id)
                .and_then(|s| s.strip_prefix("-BO"))
                .is_some_and(|n| n.parse::<u32>().is_ok_and(|i| i > 0))
        {
            break;
        }
        let Some(original) = parent.lines.iter().find(|l| {
            fields["split_from_line_no"] == l.line_no
                && l.item_id == line.item_id
                && l.unit == line.unit
                && l.wbs_id == line.wbs_id
        }) else {
            break;
        };
        sources.push(parent.id.as_str());
        order = parent;
        line = original;
    }
    sources
}

fn commitments<'a>(
    orders: &'a [SalesOrderRecord],
    preview: Option<&'a SalesOrderRecord>,
) -> (Vec<Demand<'a>>, Vec<Demand<'a>>) {
    let mut firm = Vec::new();
    let mut drafts = Vec::new();
    let current: BTreeMap<_, _> = orders
        .iter()
        .chain(preview)
        .map(|order| (order.id.as_str(), order))
        .collect();
    for &order in current.values() {
        let lines = match order.status {
            SalesOrderStatus::Confirmed
            | SalesOrderStatus::InProduction
            | SalesOrderStatus::PartiallyShipped => &mut firm,
            SalesOrderStatus::Draft => &mut drafts,
            _ => continue,
        };
        for line in &order.lines {
            lines.push(Demand {
                order,
                line,
                source_orders: production_sources(&current, order, line),
                location: (effective_line_plant(order, line), line.wbs_id.clone()),
                due: line
                    .requested_date
                    .or(order.requested_date)
                    .unwrap_or(NaiveDate::MAX),
            });
        }
    }
    firm.sort_by(|a, b| a.priority().cmp(&b.priority()));
    drafts.sort_by_key(|d| (&d.order.id, d.due, d.line.line_no));
    (firm, drafts)
}

impl Pool {
    fn protect(&mut self, held: Decimal) {
        let now = held.min(self.free - self.taken);
        self.free -= now;
        let mut remaining = held - now;
        for incoming in &mut self.receipts {
            if remaining.is_zero() {
                break;
            }
            if incoming.order_id.is_some() {
                continue;
            }
            let used = remaining.min(incoming.receipt.qty - incoming.taken);
            incoming.taken += used;
            remaining -= used;
        }
        self.unmet += remaining;
    }

    fn take(&mut self, demand: &Demand<'_>, other_plants: Decimal, checking: bool) -> Coverage {
        let available = self.free - self.taken;
        let mut coverage = Coverage {
            on_hand: self.on_hand,
            available,
            taken: self.taken,
            other_plants,
            expected: Vec::new(),
        };
        let now = demand.qty().min(available);
        self.taken += now;
        if checking {
            self.checked += now;
        }
        let mut needed = demand.qty() - now;
        for supply in &mut self.receipts {
            let receipt = &supply.receipt;
            if needed.is_zero() {
                break;
            }
            if supply
                .order_id
                .as_ref()
                .is_some_and(|id| !demand.can_use(id))
            {
                continue;
            }
            let qty = (receipt.qty - supply.taken).min(needed);
            if qty.is_zero() {
                continue;
            }
            supply.taken += qty;
            if checking {
                supply.checked += qty;
            }
            needed -= qty;
            // Late supply still belongs to the earlier order, but misses its requested date.
            if receipt.due_date <= demand.due {
                coverage.expected.push(ExpectedReceipt {
                    id: receipt.id.clone(),
                    due_date: receipt.due_date,
                    qty: qty.normalize(),
                    remaining_qty: receipt.qty.normalize(),
                });
            }
        }
        if !checking {
            self.unmet += needed;
        }
        coverage
    }
}

impl Supply {
    pub fn new(
        ledger: &StockLedger,
        work_orders: &[WorkOrderRecord],
        receipts: Vec<ScheduledReceipt>,
        today: NaiveDate,
    ) -> Self {
        let mut supply = Self::default();
        for pos in ledger.positions() {
            let project = match &pos.key.bucket {
                StockBucket::Unrestricted => None,
                StockBucket::ProjectQStock(wbs) => Some(wbs.clone()),
                _ => continue,
            };
            let pool = supply
                .0
                .entry(pos.key.part_id.clone())
                .or_default()
                .entry((pos.key.plant.clone(), project))
                .or_default();
            pool.on_hand += pos.on_hand;
            pool.free += pos.available();
        }
        for receipt in receipts {
            supply.add_receipt(receipt, None, None);
        }
        for wo in work_orders {
            let qty = expected_output(wo, today);
            if qty > Decimal::ZERO {
                supply.add_receipt(
                    ScheduledReceipt {
                        id: wo.id.clone(),
                        part_id: wo.item_id.clone(),
                        plant: wo.plant_id.clone(),
                        source: SupplySource::WorkOrder,
                        due_date: wo.due_date,
                        qty,
                    },
                    wo.sales_order_id.clone().filter(|id| !id.is_empty()),
                    wo.wbs_id.clone(),
                );
            }
        }
        for pool in supply
            .0
            .values_mut()
            .flat_map(|locations| locations.values_mut())
        {
            pool.receipts.sort_by(|a, b| {
                (a.receipt.due_date, &a.receipt.id).cmp(&(b.receipt.due_date, &b.receipt.id))
            });
        }
        supply
    }

    fn add_receipt(
        &mut self,
        receipt: ScheduledReceipt,
        order_id: Option<String>,
        project: Option<WbsId>,
    ) {
        let locations = self.0.entry(receipt.part_id.clone()).or_default();
        let pool = locations
            .entry((receipt.plant.clone(), project))
            .or_default();
        pool.receipts.push(Incoming {
            receipt,
            order_id,
            taken: Decimal::ZERO,
            checked: Decimal::ZERO,
        });
    }

    fn cover(&mut self, demand: &Demand<'_>) -> Coverage {
        let locations = self.0.entry(demand.line.item_id.clone()).or_default();
        let other_plants = locations
            .iter()
            .filter(|((pid, project), _)| {
                *pid != demand.location.0 && *project == demand.location.1
            })
            .map(|(_, pool)| pool.free - pool.taken)
            .sum();
        locations
            .entry(demand.location.clone())
            .or_default()
            .take(demand, other_plants, false)
    }

    pub fn for_orders(
        mut self,
        orders: &[SalesOrderRecord],
        preview: Option<&SalesOrderRecord>,
    ) -> OrderCoverage {
        let (firm, drafts) = commitments(orders, preview);
        let mut lines = OrderCoverage::new();
        for d in firm {
            lines
                .entry(d.order.id.clone())
                .or_default()
                .insert(d.line.line_no, self.cover(&d));
        }
        // Each draft previews the same uncommitted supply without taking it from another draft.
        for draft in drafts.chunk_by(|a, b| a.order.id == b.order.id) {
            let mut view = Self::default();
            for d in draft {
                let key = &d.line.item_id;
                view.0
                    .entry(key.clone())
                    .or_insert_with(|| self.0.get(key).cloned().unwrap_or_default());
                lines
                    .entry(d.order.id.clone())
                    .or_default()
                    .insert(d.line.line_no, view.cover(d));
            }
        }
        lines
    }

    pub fn for_check(
        mut self,
        orders: &[SalesOrderRecord],
        report: &bomcad_ops::service::transfers::PlantStockReport,
        (order_id, line_no): (Option<&str>, Option<u32>),
        part: &PartId,
        plant: &PlantId,
        requested: NaiveDate,
    ) -> BTreeMap<PlantId, PlantSupply> {
        let (firm, _) = commitments(orders, None);
        let checked = firm.iter().find(|d| {
            Some(d.order.id.as_str()) == order_id
                && line_no.is_none_or(|n| n == d.line.line_no)
                && &d.line.item_id == part
                && &d.location.0 == plant
                && d.location.1.is_none()
                && d.qty() > Decimal::ZERO
        });
        let mut reserve = Decimal::ZERO;
        for (item_id, plant_id, stock) in report.commitments() {
            let pool = self.0.entry(PartId::new(item_id)).or_default()
                .entry((PlantId::new(plant_id), None)).or_default();
            let firm_claims = stock.production_demand() + stock.outbound;
            if checked.is_some() && item_id == part.as_str() && plant_id == plant.as_str() {
                reserve = stock.safety_stock;
                pool.protect(firm_claims);
            } else {
                pool.protect(firm_claims + stock.safety_stock);
            }
        }
        let order_id = checked.map(|d| d.order.id.as_str());
        // Testing an earlier date keeps the order's place in line. New demand
        // draws on supply still free after firm commitments.
        let cutoff = checked.map(|d| {
            (
                requested.max(d.due),
                d.order.order_date,
                d.order.id.as_str(),
                line_no.unwrap_or(u32::MAX),
            )
        });
        for d in &firm {
            if &d.location.0 == plant && cutoff.is_some_and(|priority| d.priority() > priority) {
                continue;
            }
            let location = &d.location;
            let Some(pool) = self
                .0
                .get_mut(&d.line.item_id)
                .and_then(|l| l.get_mut(location))
            else {
                continue;
            };
            // Return only the checked demand's share. Earlier deliveries on the same
            // order keep their place when the buyer asks about a later line.
            let checking = Some(d.order.id.as_str()) == order_id
                && line_no.is_none_or(|n| n == d.line.line_no)
                && &d.line.item_id == part
                && &location.0 == plant
                && location.1.is_none();
            pool.take(d, Decimal::ZERO, checking);
        }
        let mut result = BTreeMap::<PlantId, PlantSupply>::new();
        for (item, locations) in self.0 {
            for ((pid, project), mut pool) in locations {
                if project.is_some() {
                    continue;
                }
                let view = result.entry(pid.clone()).or_default();
                if &item == part && &pid == plant && reserve > Decimal::ZERO {
                    // Honor existing commitments first. Hold back the reserve before
                    // releasing this order's share, so increases cannot draw it down.
                    let above_reserve =
                        (pool.free - pool.taken + pool.checked - reserve).max(Decimal::ZERO);
                    view.from_reserve = (pool.checked - above_reserve).max(Decimal::ZERO);
                    pool.protect(reserve);
                }
                pool.taken -= pool.checked;
                if &item == part {
                    view.on_hand = pool.on_hand;
                    view.prior = pool.taken;
                    if checked.is_none() {
                        view.replenish = pool.unmet;
                    }
                }
                view.available.insert(item.clone(), pool.free - pool.taken);
                for incoming in pool.receipts {
                    if incoming
                        .order_id
                        .as_deref()
                        .is_some_and(|id| !checked.is_some_and(|d| d.can_use(id)))
                    {
                        continue;
                    }
                    let free = incoming.receipt.qty - incoming.taken + incoming.checked;
                    view.receipts.push(ReceiptAvailability { order: incoming.receipt, free });
                }
            }
        }
        result
    }
}

#[derive(Default)]
pub(super) struct PlantSupply {
    pub on_hand: Decimal,
    pub prior: Decimal,
    pub from_reserve: Decimal,
    pub replenish: Decimal,
    pub available: BTreeMap<PartId, Decimal>,
    pub receipts: Vec<ReceiptAvailability>,
}

pub(super) struct ReceiptAvailability {
    pub order: ScheduledReceipt,
    pub free: Decimal,
}
