//! SAP `MD07` Collective MRP Controller Cockpit (`DISPO` traffic-light overview, Range of Coverage,
//! SAP exception groups 01–08, and collective `MD14` / `CO41` planned-order conversion readiness).

use std::collections::BTreeMap;

use bomcad_erp_core::{PartId, PlantId};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::model::{
    Md04ElementKind, Md04List, MrpException, MrpExceptionKind, MrpOutput, PlannedOrder,
    PlannedOrderKind, PlanningSegment, PlantPartKey,
};

/// Traffic-light urgency classification for an [`Md07Row`] in the MRP controller cockpit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Md07ActionPriority {
    /// Immediate shortage, past-due order/demand, negative stock, or zero days of supply under open demand.
    Critical,
    /// Rescheduling needed (`Expedite` / `Defer` / `Cancel`), safety-stock breach, or `FXHOR` fence push-out.
    Warning,
    /// Fully covered across planning horizon with zero exceptions.
    Healthy,
}

/// Single `(PartId, PlantId, PlanningSegment)` material row inside an [`Md07Cockpit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Md07Row {
    pub key: PlantPartKey,
    pub part_id: PartId,
    pub plant_id: PlantId,
    pub segment: PlanningSegment,
    /// SAP MRP controller (`MARC-DISPO`, e.g. `"M01"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_controller: Option<String>,
    pub llc: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub on_hand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_demand: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_scheduled_receipts: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_planned_order_qty: Decimal,
    /// Stock Days' Supply / Range of Coverage (`RDS1`) in calendar days (`None` when zero demand).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub days_of_supply: Option<Decimal>,
    /// Receipt Days' Supply (`RDS2`, including firm scheduled receipts) in calendar days.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub receipt_days_of_supply: Option<Decimal>,
    /// SAP exception group counts for groups `1..=8`:
    /// - `1`: New order proposals / `FXHOR` planning time fence push-outs
    /// - `2`: Opening / requirement date in the past (`PastDue`)
    /// - `3`: Scheduled receipt in the past (`PastDue` receipt)
    /// - `4`: Bring process forward (`Expedite`, SAP msg 10)
    /// - `5`: Postpone process (`Defer`, SAP msg 15)
    /// - `6`: Cancel process (`Cancel`, SAP msg 20)
    /// - `7`: Shortage / stock falls below zero (`Shortage`)
    /// - `8`: Safety stock breach (`SafetyStockBreach`)
    pub exception_group_counts: BTreeMap<u8, usize>,
    pub total_exceptions: usize,
    pub planned_orders_count: usize,
    pub firmed_orders_count: usize,
    /// Planned external `Buy` order IDs ready for collective `MD14` PR conversion.
    pub convertible_pr_order_ids: Vec<String>,
    /// Planned inter-plant `Transfer` (`SOBSL=40`) order IDs ready for STO conversion.
    #[serde(default)]
    pub convertible_sto_order_ids: Vec<String>,
    /// Count of planned inter-plant `Transfer` (`SOBSL=40`) orders on this row.
    #[serde(default)]
    pub transfer_order_count: usize,
    /// Planned `Make` order IDs ready for collective `CO41` Work Order conversion.
    pub convertible_wo_order_ids: Vec<String>,
    pub action_priority: Md07ActionPriority,
}

impl Md07Row {
    /// Returns the count for SAP exception group `group` (`1..=8`).
    pub fn group_count(&self, group: u8) -> usize {
        self.exception_group_counts.get(&group).copied().unwrap_or(0)
    }
}

/// Complete SAP `MD07` Collective MRP Controller Cockpit output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Md07Cockpit {
    pub planning_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_controller_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant_filter: Option<String>,
    pub rows: Vec<Md07Row>,
    pub critical_count: usize,
    pub warning_count: usize,
    pub healthy_count: usize,
    pub total_planned_orders: usize,
    pub total_convertible_pr_orders: usize,
    #[serde(default)]
    pub total_convertible_sto_orders: usize,
    pub total_convertible_wo_orders: usize,
    pub exception_group_totals: BTreeMap<u8, usize>,
}

/// Maps an [`MrpException`] to its canonical SAP `MD07` exception group (`1..=8`).
pub fn sap_exception_group_for(exc: &MrpException) -> u8 {
    if (1..=8).contains(&exc.sap_exception_group) {
        return exc.sap_exception_group;
    }
    match exc.kind {
        MrpExceptionKind::PastDue => 2,
        MrpExceptionKind::Expedite => 4,
        MrpExceptionKind::Defer => 5,
        MrpExceptionKind::Cancel => 6,
        MrpExceptionKind::Shortage => 7,
        MrpExceptionKind::SafetyStockBreach => 8,
    }
}

/// Builds the SAP `MD07` Collective MRP Controller Cockpit from an [`MrpOutput`],
/// optionally filtered by `mrp_controller_filter` (`DISPO`) and/or `plant_filter`.
pub fn build_md07_cockpit(
    output: &MrpOutput,
    mrp_controller_filter: Option<&str>,
    plant_filter: Option<&str>,
) -> Md07Cockpit {
    // Collect MD04 lists from `md04_by_key` (multi-plant + segment), falling back to legacy `md04`.
    let md04_entries: Vec<(PlantPartKey, &Md04List)> = if !output.md04_by_key.is_empty() {
        output
            .md04_by_key
            .iter()
            .map(|(k, v)| (k.clone(), v))
            .collect()
    } else {
        output
            .md04
            .values()
            .map(|list| {
                (
                    PlantPartKey {
                        part_id: list.part_id.clone(),
                        plant_id: list.plant.clone(),
                        segment: list.segment.clone(),
                    },
                    list,
                )
            })
            .collect()
    };

    // Index planned orders by `PlantPartKey`.
    let mut orders_by_key: BTreeMap<PlantPartKey, Vec<&PlannedOrder>> = BTreeMap::new();
    for plo in &output.planned_orders {
        let seg = output
            .order_segments
            .get(&plo.id)
            .cloned()
            .unwrap_or(PlanningSegment::PlantUnrestricted);
        let key = PlantPartKey {
            part_id: plo.part_id.clone(),
            plant_id: plo.plant.clone(),
            segment: seg,
        };
        orders_by_key.entry(key).or_default().push(plo);
    }

    // Index exceptions by `PlantPartKey` (supporting legacy exceptions with `plant: None`).
    let mut excs_by_key: BTreeMap<PlantPartKey, Vec<&MrpException>> = BTreeMap::new();
    for exc in &output.exceptions {
        if let Some(pl) = &exc.plant {
            let key = PlantPartKey {
                part_id: exc.part_id.clone(),
                plant_id: pl.clone(),
                segment: exc.segment.clone(),
            };
            excs_by_key.entry(key).or_default().push(exc);
        } else {
            for (k, _) in &md04_entries {
                if k.part_id == exc.part_id && k.segment == exc.segment {
                    excs_by_key.entry(k.clone()).or_default().push(exc);
                }
            }
        }
    }

    let mut rows: Vec<Md07Row> = Vec::new();
    let mut exception_group_totals: BTreeMap<u8, usize> = (1..=8).map(|g| (g, 0)).collect();

    for (key, list) in md04_entries {
        if let Some(pf) = plant_filter {
            if key.plant_id.0 != pf {
                continue;
            }
        }

        let controller = list.mrp_controller.clone().or_else(|| {
            output
                .part_controllers
                .get(&(key.part_id.clone(), key.plant_id.clone()))
                .cloned()
        });

        if let Some(cf) = mrp_controller_filter {
            if controller.as_deref() != Some(cf) {
                continue;
            }
        }

        let on_hand = list
            .rows
            .first()
            .filter(|r| matches!(r.kind, Md04ElementKind::Stock))
            .map(|r| r.available_qty)
            .unwrap_or(Decimal::ZERO);

        let mut total_demand = Decimal::ZERO;
        let mut total_scheduled_receipts = Decimal::ZERO;
        let mut demand_events: Vec<(NaiveDate, Decimal)> = Vec::new();
        let mut receipt_events: Vec<(NaiveDate, Decimal)> = Vec::new();

        for row in &list.rows {
            match row.kind {
                Md04ElementKind::IndependentDemand(_) | Md04ElementKind::DependentDemand => {
                    let q = (-row.change_qty).max(Decimal::ZERO);
                    if q > Decimal::ZERO {
                        total_demand += q;
                        demand_events.push((row.date, q));
                    }
                }
                Md04ElementKind::ScheduledReceipt(_) => {
                    if row.change_qty > Decimal::ZERO {
                        total_scheduled_receipts += row.change_qty;
                        receipt_events.push((row.date, row.change_qty));
                    }
                }
                Md04ElementKind::Stock | Md04ElementKind::PlannedOrder(_) => {}
            }
        }

        let days_of_supply = compute_days_of_supply(
            output.planning_date,
            on_hand,
            &[],
            &demand_events,
        );
        let receipt_days_of_supply = compute_days_of_supply(
            output.planning_date,
            on_hand,
            &receipt_events,
            &demand_events,
        );

        let mut exception_group_counts: BTreeMap<u8, usize> = (1..=8).map(|g| (g, 0)).collect();
        let mut has_critical_exc = false;
        let mut has_warning_exc = false;
        let mut total_exceptions = 0usize;

        if let Some(excs) = excs_by_key.get(&key) {
            for exc in excs {
                let grp = sap_exception_group_for(exc);
                *exception_group_counts.entry(grp).or_insert(0) += 1;
                *exception_group_totals.entry(grp).or_insert(0) += 1;
                total_exceptions += 1;

                match exc.kind {
                    MrpExceptionKind::Shortage if grp == 1 => {
                        // FXHOR planning time fence push-out is a Warning unless also past due/short.
                        has_warning_exc = true;
                    }
                    MrpExceptionKind::SafetyStockBreach if grp == 7 => has_critical_exc = true,
                    MrpExceptionKind::Shortage | MrpExceptionKind::PastDue => {
                        has_critical_exc = true;
                    }
                    MrpExceptionKind::Expedite
                    | MrpExceptionKind::Defer
                    | MrpExceptionKind::Cancel
                    | MrpExceptionKind::SafetyStockBreach => {
                        has_warning_exc = true;
                    }
                }
            }
        }

        let key_orders = orders_by_key.get(&key).cloned().unwrap_or_default();
        let planned_orders_count = key_orders.len();
        let mut total_planned_order_qty = Decimal::ZERO;
        let mut firmed_orders_count = 0usize;
        let mut convertible_pr_order_ids = Vec::new();
        let mut convertible_sto_order_ids = Vec::new();
        let mut convertible_wo_order_ids = Vec::new();

        for plo in key_orders {
            total_planned_order_qty += plo.qty;
            if output.firmed_order_ids.contains(&plo.id) {
                firmed_orders_count += 1;
            }
            match plo.kind {
                PlannedOrderKind::Make => convertible_wo_order_ids.push(plo.id.clone()),
                PlannedOrderKind::Buy => convertible_pr_order_ids.push(plo.id.clone()),
                PlannedOrderKind::Transfer { .. } => {
                    convertible_sto_order_ids.push(plo.id.clone())
                }
            }
        }
        let transfer_order_count = convertible_sto_order_ids.len();

        let action_priority = if has_critical_exc
            || on_hand < Decimal::ZERO
            || (total_demand > Decimal::ZERO && days_of_supply == Some(Decimal::ZERO))
        {
            Md07ActionPriority::Critical
        } else if has_warning_exc || on_hand < list.safety_stock {
            Md07ActionPriority::Warning
        } else {
            Md07ActionPriority::Healthy
        };

        rows.push(Md07Row {
            key: key.clone(),
            part_id: key.part_id,
            plant_id: key.plant_id,
            segment: key.segment,
            mrp_controller: controller,
            llc: list.llc,
            on_hand,
            safety_stock: list.safety_stock,
            total_demand,
            total_scheduled_receipts,
            total_planned_order_qty,
            days_of_supply,
            receipt_days_of_supply,
            exception_group_counts,
            total_exceptions,
            planned_orders_count,
            firmed_orders_count,
            convertible_pr_order_ids,
            convertible_sto_order_ids,
            transfer_order_count,
            convertible_wo_order_ids,
            action_priority,
        });
    }

    rows.sort_by(|a, b| {
        a.action_priority
            .cmp(&b.action_priority)
            .then_with(|| a.plant_id.cmp(&b.plant_id))
            .then_with(|| a.part_id.cmp(&b.part_id))
            .then_with(|| a.segment.cmp(&b.segment))
    });

    let critical_count = rows
        .iter()
        .filter(|r| r.action_priority == Md07ActionPriority::Critical)
        .count();
    let warning_count = rows
        .iter()
        .filter(|r| r.action_priority == Md07ActionPriority::Warning)
        .count();
    let healthy_count = rows
        .iter()
        .filter(|r| r.action_priority == Md07ActionPriority::Healthy)
        .count();
    let total_planned_orders: usize = rows.iter().map(|r| r.planned_orders_count).sum();
    let total_convertible_pr_orders: usize =
        rows.iter().map(|r| r.convertible_pr_order_ids.len()).sum();
    let total_convertible_sto_orders: usize =
        rows.iter().map(|r| r.convertible_sto_order_ids.len()).sum();
    let total_convertible_wo_orders: usize =
        rows.iter().map(|r| r.convertible_wo_order_ids.len()).sum();

    Md07Cockpit {
        planning_date: output.planning_date,
        mrp_controller_filter: mrp_controller_filter.map(ToString::to_string),
        plant_filter: plant_filter.map(ToString::to_string),
        rows,
        critical_count,
        warning_count,
        healthy_count,
        total_planned_orders,
        total_convertible_pr_orders,
        total_convertible_sto_orders,
        total_convertible_wo_orders,
        exception_group_totals,
    }
}

/// Computes SAP `MD07` Range of Coverage (`days_of_supply`) in calendar days.
fn compute_days_of_supply(
    planning_date: NaiveDate,
    on_hand: Decimal,
    receipts: &[(NaiveDate, Decimal)],
    demands: &[(NaiveDate, Decimal)],
) -> Option<Decimal> {
    if demands.is_empty() {
        return None;
    }

    let mut total_demand = Decimal::ZERO;
    let mut last_demand_date = planning_date;
    let mut events: BTreeMap<NaiveDate, (Decimal, Decimal)> = BTreeMap::new();
    for &(dt, q) in receipts {
        events.entry(dt).or_default().0 += q;
    }
    for &(dt, q) in demands {
        events.entry(dt).or_default().1 += q;
        total_demand += q;
        if dt > last_demand_date {
            last_demand_date = dt;
        }
    }

    if total_demand <= Decimal::ZERO {
        return None;
    }

    let mut avail = on_hand;
    if avail <= Decimal::ZERO && receipts.is_empty() {
        return Some(Decimal::ZERO);
    }

    for (&dt, &(sup, dem)) in &events {
        avail += sup;
        avail -= dem;
        if avail < Decimal::ZERO {
            let days = (dt - planning_date).num_days().max(0);
            return Some(Decimal::from(days));
        }
    }

    // Stock (plus optional firm receipts) covers the entire horizon without stockout:
    // extrapolate remaining coverage using average daily demand rate across the horizon.
    let horizon_days = (last_demand_date - planning_date).num_days().max(1);
    let total_supply = on_hand + receipts.iter().map(|(_, q)| *q).sum::<Decimal>();
    if total_supply <= Decimal::ZERO {
        return Some(Decimal::ZERO);
    }
    let avg_daily = total_demand / Decimal::from(horizon_days);
    if avg_daily <= Decimal::ZERO {
        return None;
    }
    Some((total_supply / avg_daily).round_dp(1))
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::BusinessCalendar;
    use chrono::NaiveDate;
    use rust_decimal::Decimal;

    use super::*;
    use crate::engine::run_mrp_v2;
    use crate::model::{DemandSource, IndependentDemand, MakeOrBuyV2, MrpPartV2, MrpV2Input};

    #[test]
    fn md07_separates_stock_transfers_from_purchase_requisitions() {
        let cal = BusinessCalendar::standard_mon_fri("GLOBAL");
        let planning_date = NaiveDate::from_ymd_opt(2027, 2, 1).unwrap();

        let mut input = MrpV2Input::new(planning_date, cal)
            .with_part(MrpPartV2::new(
                "TRANSFER-PART",
                "P200",
                MakeOrBuyV2::Transfer {
                    source_plant: PlantId::new("P100"),
                    transit_days: 3,
                },
                3,
                Decimal::from(25),
            ))
            .with_part(MrpPartV2::new(
                "TRANSFER-PART",
                "P100",
                MakeOrBuyV2::Make,
                4,
                Decimal::from(25),
            ))
            .with_part(MrpPartV2::new(
                "BUY-PART",
                "P200",
                MakeOrBuyV2::Buy,
                2,
                Decimal::from(15),
            ))
            .with_plant_stock("TRANSFER-PART", "P200", Decimal::ZERO)
            .with_plant_stock("TRANSFER-PART", "P100", Decimal::ZERO)
            .with_plant_stock("BUY-PART", "P200", Decimal::ZERO);

        input.independent_demands = vec![
            IndependentDemand {
                id: "SO-STO-1".into(),
                part_id: PartId::new("TRANSFER-PART"),
                plant: PlantId::new("P200"),
                source: DemandSource::SalesOrder,
                due_date: NaiveDate::from_ymd_opt(2027, 2, 19).unwrap(),
                qty: Decimal::from(12),
            },
            IndependentDemand {
                id: "SO-BUY-1".into(),
                part_id: PartId::new("BUY-PART"),
                plant: PlantId::new("P200"),
                source: DemandSource::SalesOrder,
                due_date: NaiveDate::from_ymd_opt(2027, 2, 19).unwrap(),
                qty: Decimal::from(8),
            },
        ];

        let out = run_mrp_v2(&input).expect("run mrp");
        let cockpit = build_md07_cockpit(&out, None, None);

        let transfer_row = cockpit
            .rows
            .iter()
            .find(|r| r.part_id.as_str() == "TRANSFER-PART" && r.plant_id.as_str() == "P200")
            .expect("P200 transfer row");
        assert!(transfer_row.convertible_pr_order_ids.is_empty());
        assert_eq!(transfer_row.convertible_sto_order_ids.len(), 1);
        assert_eq!(transfer_row.transfer_order_count, 1);
        assert!(transfer_row.convertible_wo_order_ids.is_empty());

        let make_row = cockpit
            .rows
            .iter()
            .find(|r| r.part_id.as_str() == "TRANSFER-PART" && r.plant_id.as_str() == "P100")
            .expect("P100 supplying make row");
        assert_eq!(make_row.convertible_wo_order_ids.len(), 1);
        assert!(make_row.convertible_sto_order_ids.is_empty());
        assert_eq!(make_row.transfer_order_count, 0);

        let buy_row = cockpit
            .rows
            .iter()
            .find(|r| r.part_id.as_str() == "BUY-PART" && r.plant_id.as_str() == "P200")
            .expect("P200 external buy row");
        assert_eq!(buy_row.convertible_pr_order_ids.len(), 1);
        assert!(buy_row.convertible_sto_order_ids.is_empty());
        assert_eq!(buy_row.transfer_order_count, 0);

        assert_eq!(cockpit.total_convertible_pr_orders, 1);
        assert_eq!(cockpit.total_convertible_sto_orders, 1);
        assert_eq!(cockpit.total_convertible_wo_orders, 1);
    }
}
