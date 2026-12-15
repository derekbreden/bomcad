//! A released order has first claim on its unissued material at its own plant.
//! A reservation is a claim on quantity. The picker still chooses the bin and lot.

use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyCode, PartId, PlantId, Qty, Unit, WbsId};
use bomcad_ledger::{LedgerPolicy, StockBucket, StockLedger};
use bomcad_master::WorkOrderComponentRecord;
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::engine::OpsEngine;

#[derive(Default, Clone)]
struct Balance {
    free: Decimal,
    held: Decimal,
    first: Option<String>,
}

impl Balance {
    fn hold(&mut self, job: &str, needed: Decimal) -> Decimal {
        let take = self.free.min(needed);
        if take > Decimal::ZERO {
            self.free -= take;
            self.held += take;
            self.first.get_or_insert_with(|| job.to_owned());
        }
        needed - take
    }
}

#[derive(Clone, Default)]
pub(super) struct KitStock {
    common: Balance,
    project: Balance,
}

impl KitStock {
    pub fn available(&self) -> Decimal {
        self.common.free + self.project.free
    }

    pub fn can_take(&self, bucket: &StockBucket, qty: Decimal) -> bool {
        self.balance(bucket).free >= qty
    }

    fn balance(&self, bucket: &StockBucket) -> &Balance {
        if *bucket == StockBucket::Unrestricted {
            &self.common
        } else {
            &self.project
        }
    }

    pub fn take(&mut self, bucket: &StockBucket, qty: Decimal) {
        if *bucket == StockBucket::Unrestricted {
            self.common.free -= qty;
        } else {
            self.project.free -= qty;
        }
    }

    pub fn first(&self) -> Option<&str> {
        self.common
            .first
            .as_deref()
            .or(self.project.first.as_deref())
    }

    fn held(&self) -> Decimal {
        self.common.held + self.project.held
    }
}

type Pool = (PlantId, PartId, Option<WbsId>);

#[derive(Default)]
pub(super) struct MaterialPlan {
    remaining: BTreeMap<Pool, Balance>,
    before: BTreeMap<(String, PartId), KitStock>,
}

impl MaterialPlan {
    pub fn new(ops: Option<&OpsEngine>, ledger: &StockLedger, policy: &LedgerPolicy) -> Self {
        let mut plan = Self::default();
        for position in ledger.positions() {
            let key = &position.key;
            let project = match &key.bucket {
                StockBucket::Unrestricted => None,
                StockBucket::ProjectQStock(wbs) => Some(wbs.clone()),
                _ => continue,
            };
            plan.remaining
                .entry((key.plant.clone(), key.part_id.clone(), project))
                .or_default()
                .free += position.available();
        }
        for order in ops.into_iter().flat_map(OpsEngine::released_orders) {
            let job = order.id.as_str();
            for line in &order.reservations {
                let part = &line.part_id;
                let remaining = line.remaining_qty();
                if remaining.is_zero() {
                    continue;
                }
                let before = plan.for_job(job, &order.plant, part, order.wbs_id.as_ref());
                plan.before.insert((job.to_owned(), part.clone()), before);
                let cfg = policy.part_config_for(&order.company, part);
                // Stock with an unknown conversion cannot safely be promised to the next job.
                let mut need = cfg
                    .to_base_qty(Qty::new(remaining, line.required_qty.unit))
                    .map(|qty| qty.value)
                    .unwrap_or(Decimal::MAX);
                if let Some(wbs) = &order.wbs_id {
                    need = plan
                        .remaining
                        .entry((order.plant.clone(), part.clone(), Some(wbs.clone())))
                        .or_default()
                        .hold(job, need);
                }
                plan.remaining
                    .entry((order.plant.clone(), part.clone(), None))
                    .or_default()
                    .hold(job, need);
            }
        }
        plan
    }

    pub fn for_job(
        &self,
        job: &str,
        plant: &PlantId,
        part: &PartId,
        wbs: Option<&WbsId>,
    ) -> KitStock {
        if let Some(stock) = self.before.get(&(job.to_owned(), part.clone())) {
            return stock.clone();
        }
        let balance = |project| {
            self.remaining
                .get(&(plant.clone(), part.clone(), project))
                .cloned()
                .unwrap_or_default()
        };
        KitStock {
            common: balance(None),
            project: wbs.map(|id| balance(Some(id.clone()))).unwrap_or_default(),
        }
    }

    pub fn in_unit(
        &self,
        policy: &LedgerPolicy,
        company: &CompanyCode,
        job: &str,
        plant: &PlantId,
        part: &PartId,
        wbs: Option<&WbsId>,
        unit: Unit,
    ) -> (Decimal, Decimal, Option<String>) {
        let stock = self.for_job(job, plant, part, wbs);
        let factor = policy
            .part_config_for(company, part)
            .to_base_qty(Qty::new(Decimal::ONE, unit));
        let convert = |value: Decimal| {
            factor
                .as_ref()
                .ok()
                .and_then(|qty| value.checked_div(qty.value))
                .unwrap_or_default()
                .normalize()
        };
        (
            convert(stock.available()),
            convert(stock.held()),
            stock.first().map(str::to_owned),
        )
    }

    pub fn components(
        &self,
        policy: &LedgerPolicy,
        company: &CompanyCode,
        job: &str,
        plant: &PlantId,
        wbs: Option<&WbsId>,
        lines: &[WorkOrderComponentRecord],
    ) -> Value {
        Value::Array(
            lines
                .iter()
                .map(|line| {
                    let (free, held, first) =
                        self.in_unit(policy, company, job, plant, &line.part_id, wbs, line.unit);
                    let mut item = json!(line);
                    item["available"] = json!(free.to_string());
                    item["reserved_ahead"] = json!(held.to_string());
                    item["first_order"] = json!(first);
                    item
                })
                .collect(),
        )
    }
}
