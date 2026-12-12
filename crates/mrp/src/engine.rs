use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{BusinessCalendar, ErpError, ErpResult, PartId, PlantId};
use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::bom::CompactBom;
use crate::model::{
    DemandSource, LotSizingRule, MakeOrBuy, Md04ElementKind, Md04List, Md04Row, MrpException,
    MrpExceptionKind, MrpInput, MrpOutput, MrpPart, PeggingLink, PlannedOrder, PlannedOrderKind,
    ScheduledReceipt,
};

#[derive(Debug, Clone)]
struct DemandSlot {
    date: NaiveDate,
    qty: Decimal,
    reference_id: String,
    is_independent: bool,
    source: DemandSource,
    parent_planned_order_id: Option<String>,
    parent_part_id: Option<PartId>,
    root_demand_id: String,
    root_source: DemandSource,
    root_part_id: PartId,
    root_due_date: NaiveDate,
    level: u32,
}

#[derive(Debug, Clone)]
enum SupplySlot {
    InitialStock {
        remaining: Decimal,
    },
    ScheduledReceipt {
        remaining: Decimal,
    },
    PlannedOrder {
        id: String,
        remaining: Decimal,
    },
}

/// Applies the part's [`LotSizingRule`] to a net requirement at `bucket_idx`.
pub fn apply_lot_sizing(
    rule: LotSizingRule,
    net_req: Decimal,
    bucket_date: NaiveDate,
    future_net_changes: &[(NaiveDate, Decimal)],
    calendar: &BusinessCalendar,
) -> ErpResult<Decimal> {
    if net_req <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    match rule {
        LotSizingRule::LotForLot => Ok(net_req),
        LotSizingRule::FixedOrderQty(foq) => {
            if foq <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "FixedOrderQty must be strictly positive".into(),
                ));
            }
            let mult = net_req
                .checked_div(foq)
                .ok_or_else(|| {
                    ErpError::Validation(
                        "numeric overflow computing FixedOrderQty multiple".into(),
                    )
                })?
                .ceil();
            mult.checked_mul(foq).ok_or_else(|| {
                ErpError::Validation("numeric overflow computing FixedOrderQty order qty".into())
            })
        }
        LotSizingRule::PackMultiple(pack) => {
            if pack <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "PackMultiple must be strictly positive".into(),
                ));
            }
            let mult = net_req
                .checked_div(pack)
                .ok_or_else(|| {
                    ErpError::Validation("numeric overflow computing PackMultiple multiple".into())
                })?
                .ceil();
            mult.checked_mul(pack).ok_or_else(|| {
                ErpError::Validation("numeric overflow computing PackMultiple order qty".into())
            })
        }
        LotSizingRule::PeriodOfSupply(days) => {
            if days <= 1 {
                return Ok(net_req);
            }
            let window_end = calendar.add_working_days(bucket_date, (days as i64) - 1);
            // Accumulate running net deficit across future buckets inside [bucket_date, window_end].
            // Starting right after covering `net_req` (so balance at `bucket_date` is at safety_stock),
            // track the deepest additional dip below 0 within the window.
            let mut running = Decimal::ZERO;
            let mut extra_needed = Decimal::ZERO;
            for &(d, net_delta) in future_net_changes {
                if d <= bucket_date {
                    continue;
                }
                if d > window_end {
                    break;
                }
                running = running.checked_add(net_delta).ok_or_else(|| {
                    ErpError::Validation(
                        "numeric overflow computing PeriodOfSupply running balance".into(),
                    )
                })?;
                if running < -extra_needed {
                    extra_needed = -running;
                }
            }
            net_req.checked_add(extra_needed).ok_or_else(|| {
                ErpError::Validation(
                    "numeric overflow computing PeriodOfSupply order qty".into(),
                )
            })
        }
    }
}

/// Executes full level-by-level time-phased MRP (`MD04`) with working-day lead-time offsetting,
/// lot sizing, SAP-style exception messages, and exact multi-level pegging trees.
pub fn run_mrp(input: &MrpInput) -> ErpResult<MrpOutput> {
    let part_ids: Vec<PartId> = input.parts.iter().map(|p| p.part_id.clone()).collect();
    let bom = CompactBom::build(&part_ids, &input.bom_edges)?;

    let mut part_map: BTreeMap<PartId, MrpPart> = BTreeMap::new();
    for p in &input.parts {
        if p.safety_stock < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "part '{}' has negative safety_stock",
                p.part_id
            )));
        }
        part_map.insert(p.part_id.clone(), p.clone());
    }

    // Group scheduled receipts by part.
    let mut receipts_by_part: BTreeMap<PartId, Vec<ScheduledReceipt>> = BTreeMap::new();
    for r in &input.scheduled_receipts {
        if r.qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "scheduled receipt '{}' has non-positive qty",
                r.id
            )));
        }
        receipts_by_part
            .entry(r.part_id.clone())
            .or_default()
            .push(r.clone());
    }

    // Group demands (independent + propagated dependent) by part.
    let mut demands_by_part: BTreeMap<PartId, Vec<DemandSlot>> = BTreeMap::new();
    for d in &input.independent_demands {
        if d.qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "independent demand '{}' has non-positive qty",
                d.id
            )));
        }
        demands_by_part
            .entry(d.part_id.clone())
            .or_default()
            .push(DemandSlot {
                date: d.due_date,
                qty: d.qty,
                reference_id: d.id.clone(),
                is_independent: true,
                source: d.source.clone(),
                parent_planned_order_id: None,
                parent_part_id: None,
                root_demand_id: d.id.clone(),
                root_source: d.source.clone(),
                root_part_id: d.part_id.clone(),
                root_due_date: d.due_date,
                level: 0,
            });
    }

    let mut llc_by_part: BTreeMap<PartId, u32> = BTreeMap::new();
    for (idx, part_id) in bom.idx_to_part.iter().enumerate() {
        llc_by_part.insert(part_id.clone(), bom.llc[idx]);
    }

    let mut all_planned_orders: Vec<PlannedOrder> = Vec::new();
    let mut all_pegging_links: Vec<PeggingLink> = Vec::new();
    let mut all_exceptions: Vec<MrpException> = Vec::new();
    let mut md04_map: BTreeMap<PartId, Md04List> = BTreeMap::new();
    let mut total_planned_spend = Decimal::ZERO;
    let mut order_counter: u64 = 0;

    // Level-by-level MRP explosion from LLC 0 down to max_llc.
    for level in 0..=bom.max_llc {
        // Process parts in deterministic order within each LLC level.
        let mut level_part_indices: Vec<u32> = bom.parts_at_level(level).to_vec();
        level_part_indices.sort_by(|&a, &b| bom.idx_to_part[a as usize].cmp(&bom.idx_to_part[b as usize]));

        for part_idx in level_part_indices {
            let part_id = bom.idx_to_part[part_idx as usize].clone();
            let part = part_map.get(&part_id).cloned().unwrap_or_else(|| MrpPart {
                part_id: part_id.clone(),
                plant: PlantId::new("DEFAULT"),
                lead_days: 0,
                safety_stock: Decimal::ZERO,
                lot_sizing: LotSizingRule::LotForLot,
                make_or_buy: MakeOrBuy::Buy,
                unit_cost: Decimal::ZERO,
            });

            let initial_on_hand = input
                .initial_stock
                .get(&part_id)
                .copied()
                .unwrap_or(Decimal::ZERO);

            let mut receipts = receipts_by_part.remove(&part_id).unwrap_or_default();
            receipts.sort_by(|a, b| a.due_date.cmp(&b.due_date).then_with(|| a.id.cmp(&b.id)));

            let mut demands = demands_by_part.remove(&part_id).unwrap_or_default();
            demands.sort_by(|a, b| {
                a.date
                    .cmp(&b.date)
                    .then_with(|| a.root_demand_id.cmp(&b.root_demand_id))
                    .then_with(|| a.reference_id.cmp(&b.reference_id))
            });

            let mut part_exceptions: Vec<MrpException> = Vec::new();

            // 1. Check past-due receipts & demands.
            for r in &receipts {
                if r.due_date < input.planning_date {
                    part_exceptions.push(MrpException {
                        part_id: part_id.clone(),
                        kind: MrpExceptionKind::PastDue,
                        reference_id: r.id.clone(),
                        date: r.due_date,
                        recommended_date: Some(input.planning_date),
                        qty: r.qty,
                        message: format!(
                            "Scheduled receipt '{}' is past due ({} < {})",
                            r.id, r.due_date, input.planning_date
                        ),
                    });
                }
            }
            for d in &demands {
                if d.date < input.planning_date {
                    part_exceptions.push(MrpException {
                        part_id: part_id.clone(),
                        kind: MrpExceptionKind::PastDue,
                        reference_id: d.reference_id.clone(),
                        date: d.date,
                        recommended_date: Some(input.planning_date),
                        qty: d.qty,
                        message: format!(
                            "Demand '{}' is past due ({} < {})",
                            d.reference_id, d.date, input.planning_date
                        ),
                    });
                }
            }

            // 2. SAP-style rescheduling check (Expedite / Defer / Cancel) on open scheduled receipts.
            analyze_rescheduling(
                &part,
                initial_on_hand,
                input.planning_date,
                &receipts,
                &demands,
                &mut part_exceptions,
            )?;

            // 3. Collect sorted distinct event dates across receipts & demands.
            let mut dates: BTreeSet<NaiveDate> = BTreeSet::new();
            for r in &receipts {
                dates.insert(r.due_date);
            }
            for d in &demands {
                dates.insert(d.date);
            }
            if initial_on_hand < part.safety_stock {
                dates.insert(input.planning_date);
            }

            // Build date-bucketed net changes (receipts - demands) for PeriodOfSupply look-ahead.
            let mut receipts_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
            let mut demands_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
            for r in &receipts {
                let entry = receipts_by_date.entry(r.due_date).or_default();
                *entry = entry.checked_add(r.qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing scheduled receipts for part '{part_id}'"
                    ))
                })?;
            }
            for d in &demands {
                let entry = demands_by_date.entry(d.date).or_default();
                *entry = entry.checked_add(d.qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing demands for part '{part_id}'"
                    ))
                })?;
            }
            let mut bucket_net_changes: Vec<(NaiveDate, Decimal)> = Vec::with_capacity(dates.len());
            for &dt in &dates {
                let sup = receipts_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
                let dem = demands_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
                let net = sup.checked_sub(dem).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow computing net bucket delta for part '{part_id}'"
                    ))
                })?;
                bucket_net_changes.push((dt, net));
            }

            // 4. Time-phased netting & planned order generation.
            let mut projected = initial_on_hand;
            let mut part_planned_orders: Vec<PlannedOrder> = Vec::new();
            let mut ss_breach_dates: BTreeSet<NaiveDate> = BTreeSet::new();

            // Check if initial stock itself starts below safety stock when there is no demand on planning_date.
            if initial_on_hand < part.safety_stock {
                let initial_deficit = part.safety_stock.checked_sub(initial_on_hand).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow computing initial safety-stock deficit for part '{part_id}'"
                    ))
                })?;
                ss_breach_dates.insert(input.planning_date);
                part_exceptions.push(MrpException {
                    part_id: part_id.clone(),
                    kind: MrpExceptionKind::SafetyStockBreach,
                    reference_id: "INITIAL_STOCK".into(),
                    date: input.planning_date,
                    recommended_date: Some(
                        input
                            .calendar
                            .add_working_days(input.planning_date, part.lead_days as i64),
                    ),
                    qty: initial_deficit,
                    message: format!(
                        "Initial stock ({}) below safety stock ({})",
                        initial_on_hand, part.safety_stock
                    ),
                });
            }

            for &dt in &dates {
                let sup = receipts_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
                let dem = demands_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
                projected = projected
                    .checked_add(sup)
                    .and_then(|v| v.checked_sub(dem))
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow updating projected stock for part '{part_id}'"
                        ))
                    })?;

                if projected < part.safety_stock {
                    let net_req = part.safety_stock.checked_sub(projected).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow computing net requirement for part '{part_id}'"
                        ))
                    })?;

                    if part.safety_stock > Decimal::ZERO && !ss_breach_dates.contains(&dt) {
                        ss_breach_dates.insert(dt);
                        part_exceptions.push(MrpException {
                            part_id: part_id.clone(),
                            kind: MrpExceptionKind::SafetyStockBreach,
                            reference_id: format!("BUCKET-{dt}"),
                            date: dt,
                            recommended_date: None,
                            qty: net_req,
                            message: format!(
                                "Projected stock ({}) breaches safety stock ({}) on {}",
                                projected, part.safety_stock, dt
                            ),
                        });
                    }

                    let order_qty = apply_lot_sizing(
                        part.lot_sizing,
                        net_req,
                        dt,
                        &bucket_net_changes,
                        &input.calendar,
                    )?;
                    let start_date = input
                        .calendar
                        .sub_working_days(dt, part.lead_days as i64);

                    order_counter += 1;
                    let plo_id = format!("PLO-{order_counter:06}");
                    let kind = match &part.make_or_buy {
                        MakeOrBuy::Make => PlannedOrderKind::Make,
                        MakeOrBuy::Buy => PlannedOrderKind::Buy,
                        MakeOrBuy::Transfer { source_plant } => PlannedOrderKind::Transfer {
                            source_plant: source_plant.clone(),
                        },
                    };
                    let est_cost = order_qty.checked_mul(part.unit_cost).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow computing estimated cost for part '{part_id}' (qty={order_qty}, unit_cost={})",
                            part.unit_cost
                        ))
                    })?;
                    total_planned_spend =
                        total_planned_spend.checked_add(est_cost).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow accumulating total_planned_spend at part '{part_id}'"
                            ))
                        })?;

                    if start_date < input.planning_date {
                        let earliest_arrival = input
                            .calendar
                            .add_working_days(input.planning_date, part.lead_days as i64);
                        part_exceptions.push(MrpException {
                            part_id: part_id.clone(),
                            kind: MrpExceptionKind::PastDue,
                            reference_id: plo_id.clone(),
                            date: start_date,
                            recommended_date: Some(input.planning_date),
                            qty: order_qty,
                            message: format!(
                                "Planned order '{}' start {} precedes planning date {}",
                                plo_id, start_date, input.planning_date
                            ),
                        });
                        part_exceptions.push(MrpException {
                            part_id: part_id.clone(),
                            kind: MrpExceptionKind::Shortage,
                            reference_id: plo_id.clone(),
                            date: dt,
                            recommended_date: Some(earliest_arrival),
                            qty: net_req,
                            message: format!(
                                "Shortage on {} for '{}': lead time ({}d) pushes earliest receipt to {}",
                                dt, part_id, part.lead_days, earliest_arrival
                            ),
                        });
                    }

                    part_planned_orders.push(PlannedOrder {
                        id: plo_id,
                        part_id: part_id.clone(),
                        plant: part.plant.clone(),
                        kind,
                        llc: level,
                        start_date,
                        due_date: dt,
                        qty: order_qty,
                        estimated_cost: est_cost,
                    });
                    projected = projected.checked_add(order_qty).ok_or_else(|| {
                        ErpError::Validation(format!(
                            "numeric overflow updating projected stock after planned order for part '{part_id}'"
                        ))
                    })?;
                }
            }

            // 5. FIFO supply-to-demand pegging for this part's planned orders.
            let part_pegging = compute_fifo_pegging(
                &part_id,
                initial_on_hand,
                &receipts,
                &part_planned_orders,
                &demands,
            )?;

            // 6. Explode Make planned orders down to BOM children with exact root pegging propagation.
            let (children, eff_qtys) = bom.children_of(part_idx);
            if matches!(part.make_or_buy, MakeOrBuy::Make)
                && !children.is_empty()
                && !part_planned_orders.is_empty()
            {
                let mut links_by_plo: BTreeMap<&str, Vec<&PeggingLink>> = BTreeMap::new();
                for l in &part_pegging {
                    links_by_plo
                        .entry(l.planned_order_id.as_str())
                        .or_default()
                        .push(l);
                }

                for plo in &part_planned_orders {
                    let pegged_list = links_by_plo.get(plo.id.as_str()).cloned().unwrap_or_default();
                    let mut total_pegged = Decimal::ZERO;
                    for l in &pegged_list {
                        total_pegged = total_pegged.checked_add(l.pegged_qty).ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow summing pegged qty for planned order '{}'",
                                plo.id
                            ))
                        })?;
                    }
                    let unpegged_surplus = plo
                        .qty
                        .checked_sub(total_pegged)
                        .ok_or_else(|| {
                            ErpError::Validation(format!(
                                "numeric overflow computing unpegged surplus for planned order '{}'",
                                plo.id
                            ))
                        })?
                        .max(Decimal::ZERO);

                    for (&child_idx, &eff_qty_per) in children.iter().zip(eff_qtys.iter()) {
                        let child_part_id = &bom.idx_to_part[child_idx as usize];
                        let child_demands = demands_by_part.entry(child_part_id.clone()).or_default();

                        for link in &pegged_list {
                            let child_qty =
                                link.pegged_qty.checked_mul(eff_qty_per).ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "numeric overflow exploding BOM demand {part_id} -> {child_part_id}"
                                    ))
                                })?;
                            if child_qty > Decimal::ZERO {
                                child_demands.push(DemandSlot {
                                    date: plo.start_date,
                                    qty: child_qty,
                                    reference_id: plo.id.clone(),
                                    is_independent: false,
                                    source: link.root_source.clone(),
                                    parent_planned_order_id: Some(plo.id.clone()),
                                    parent_part_id: Some(part_id.clone()),
                                    root_demand_id: link.root_demand_id.clone(),
                                    root_source: link.root_source.clone(),
                                    root_part_id: link.root_part_id.clone(),
                                    root_due_date: link.root_due_date,
                                    level: link.level + 1,
                                });
                            }
                        }

                        if unpegged_surplus > Decimal::ZERO {
                            // Safety stock or lot-size surplus still requires child components!
                            let child_qty =
                                unpegged_surplus.checked_mul(eff_qty_per).ok_or_else(|| {
                                    ErpError::Validation(format!(
                                        "numeric overflow exploding surplus BOM demand {part_id} -> {child_part_id}"
                                    ))
                                })?;
                            let (root_id, root_src, root_part, root_due, lvl) =
                                if let Some(first) = pegged_list.first() {
                                    (
                                        first.root_demand_id.clone(),
                                        first.root_source.clone(),
                                        first.root_part_id.clone(),
                                        first.root_due_date,
                                        first.level + 1,
                                    )
                                } else {
                                    (
                                        format!("SAFETY-STOCK:{}", plo.id),
                                        DemandSource::Forecast,
                                        part_id.clone(),
                                        plo.due_date,
                                        1,
                                    )
                                };
                            child_demands.push(DemandSlot {
                                date: plo.start_date,
                                qty: child_qty,
                                reference_id: plo.id.clone(),
                                is_independent: false,
                                source: root_src.clone(),
                                parent_planned_order_id: Some(plo.id.clone()),
                                parent_part_id: Some(part_id.clone()),
                                root_demand_id: root_id,
                                root_source: root_src,
                                root_part_id: root_part,
                                root_due_date: root_due,
                                level: lvl,
                            });
                        }
                    }
                }
            }

            // 7. Build SAP MD04 Stock/Requirements List for this part.
            let md04 = build_md04_list(
                &part,
                level,
                input.planning_date,
                initial_on_hand,
                &receipts,
                &demands,
                &part_planned_orders,
                &part_exceptions,
            )?;
            md04_map.insert(part_id, md04);

            all_planned_orders.extend(part_planned_orders);
            all_pegging_links.extend(part_pegging);
            all_exceptions.extend(part_exceptions);
        }
    }

    Ok(MrpOutput {
        planning_date: input.planning_date,
        llc_by_part,
        planned_orders: all_planned_orders,
        pegging_links: all_pegging_links,
        exceptions: all_exceptions,
        md04: md04_map,
        total_planned_spend,
    })
}

/// Evaluates each open scheduled receipt against the demand trajectory to emit
/// SAP MD04-style `Expedite`, `Defer`, or `Cancel` rescheduling recommendations.
fn analyze_rescheduling(
    part: &MrpPart,
    initial_on_hand: Decimal,
    planning_date: NaiveDate,
    receipts: &[ScheduledReceipt],
    demands: &[DemandSlot],
    exceptions: &mut Vec<MrpException>,
) -> ErpResult<()> {
    if receipts.is_empty() {
        return Ok(());
    }

    // Collect all event dates, including planning_date whenever initial stock starts below safety stock.
    let mut dates: BTreeSet<NaiveDate> = BTreeSet::new();
    for r in receipts {
        dates.insert(r.due_date);
    }
    for d in demands {
        dates.insert(d.date);
    }
    if initial_on_hand < part.safety_stock {
        dates.insert(planning_date);
    }

    // Precompute aggregate demands per date.
    let mut dem_by_date: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
    for d in demands {
        let entry = dem_by_date.entry(d.date).or_default();
        *entry = entry.checked_add(d.qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow summing demands during rescheduling for part '{}'",
                part.part_id
            ))
        })?;
    }

    for (idx, target) in receipts.iter().enumerate() {
        // Simulate stock trajectory WITHOUT `target` (keeping all earlier/other receipts)
        // to find the first date `d_need` where projected available drops below `safety_stock`.
        let mut sup_without: BTreeMap<NaiveDate, Decimal> = BTreeMap::new();
        for (j, r) in receipts.iter().enumerate() {
            if j != idx {
                let entry = sup_without.entry(r.due_date).or_default();
                *entry = entry.checked_add(r.qty).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow summing scheduled receipts during rescheduling for part '{}'",
                        part.part_id
                    ))
                })?;
            }
        }

        let mut avail = initial_on_hand;
        let mut first_need_date: Option<NaiveDate> = None;

        for &dt in &dates {
            let sup = sup_without.get(&dt).copied().unwrap_or(Decimal::ZERO);
            let dem = dem_by_date.get(&dt).copied().unwrap_or(Decimal::ZERO);
            avail = avail
                .checked_add(sup)
                .and_then(|v| v.checked_sub(dem))
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow simulating available stock during rescheduling for part '{}'",
                        part.part_id
                    ))
                })?;
            if avail < part.safety_stock {
                first_need_date = Some(dt);
                break;
            }
        }

        match first_need_date {
            None => {
                exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::Cancel,
                    reference_id: target.id.clone(),
                    date: target.due_date,
                    recommended_date: None,
                    qty: target.qty,
                    message: format!(
                        "Scheduled receipt '{}' ({}) is surplus across horizon; recommend Cancel",
                        target.id, target.qty
                    ),
                });
            }
            Some(need_date) if need_date < target.due_date => {
                exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::Expedite,
                    reference_id: target.id.clone(),
                    date: target.due_date,
                    recommended_date: Some(need_date),
                    qty: target.qty,
                    message: format!(
                        "Expedite '{}' from {} to {} to cover earlier deficit",
                        target.id, target.due_date, need_date
                    ),
                });
            }
            Some(need_date) if need_date > target.due_date => {
                exceptions.push(MrpException {
                    part_id: part.part_id.clone(),
                    kind: MrpExceptionKind::Defer,
                    reference_id: target.id.clone(),
                    date: target.due_date,
                    recommended_date: Some(need_date),
                    qty: target.qty,
                    message: format!(
                        "Defer '{}' from {} to {} (supply not needed earlier)",
                        target.id, target.due_date, need_date
                    ),
                });
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Chronological FIFO supply-to-demand pegging linking each `PlannedOrder` to the exact
/// `DemandSlot`s (and thus parent planned orders and root Sales Orders/WBS) it satisfies.
fn compute_fifo_pegging(
    part_id: &PartId,
    initial_on_hand: Decimal,
    receipts: &[ScheduledReceipt],
    planned_orders: &[PlannedOrder],
    demands: &[DemandSlot],
) -> ErpResult<Vec<PeggingLink>> {
    if planned_orders.is_empty() || demands.is_empty() {
        return Ok(Vec::new());
    }

    // Build chronological supply stream: InitialStock first, then receipts & planned orders sorted by date.
    let mut supplies: Vec<(NaiveDate, u8, SupplySlot)> = Vec::new();
    if initial_on_hand > Decimal::ZERO {
        supplies.push((
            NaiveDate::MIN,
            0,
            SupplySlot::InitialStock {
                remaining: initial_on_hand,
            },
        ));
    }
    for r in receipts {
        supplies.push((
            r.due_date,
            1,
            SupplySlot::ScheduledReceipt { remaining: r.qty },
        ));
    }
    for plo in planned_orders {
        supplies.push((
            plo.due_date,
            2,
            SupplySlot::PlannedOrder {
                id: plo.id.clone(),
                remaining: plo.qty,
            },
        ));
    }
    supplies.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut raw_links: Vec<PeggingLink> = Vec::new();
    let mut s_idx = 0usize;

    // Model negative initial_on_hand as an opening deficit demand due before all other demands,
    // so earliest supply (opening replenishment PLOs / receipts) covers the opening shortfall
    // instead of stealing pegging links from downstream WBS/Sales Order demands.
    if initial_on_hand < Decimal::ZERO {
        let mut deficit = -initial_on_hand;
        while deficit > Decimal::ZERO && s_idx < supplies.len() {
            let depleted = match &mut supplies[s_idx].2 {
                SupplySlot::InitialStock { remaining }
                | SupplySlot::ScheduledReceipt { remaining }
                | SupplySlot::PlannedOrder { remaining, .. } => {
                    if *remaining <= Decimal::ZERO {
                        true
                    } else {
                        let t = deficit.min(*remaining);
                        *remaining -= t;
                        deficit -= t;
                        *remaining <= Decimal::ZERO
                    }
                }
            };
            if depleted {
                s_idx += 1;
            }
        }
    }

    for dem in demands {
        let mut need = dem.qty;
        while need > Decimal::ZERO && s_idx < supplies.len() {
            let (take, plo_id, depleted) = match &mut supplies[s_idx].2 {
                SupplySlot::InitialStock { remaining }
                | SupplySlot::ScheduledReceipt { remaining } => {
                    if *remaining <= Decimal::ZERO {
                        (Decimal::ZERO, None, true)
                    } else {
                        let t = need.min(*remaining);
                        *remaining -= t;
                        (t, None, *remaining <= Decimal::ZERO)
                    }
                }
                SupplySlot::PlannedOrder { id, remaining } => {
                    if *remaining <= Decimal::ZERO {
                        (Decimal::ZERO, None, true)
                    } else {
                        let t = need.min(*remaining);
                        *remaining -= t;
                        (t, Some(id.clone()), *remaining <= Decimal::ZERO)
                    }
                }
            };

            need -= take;
            if let Some(id) = plo_id {
                raw_links.push(PeggingLink {
                    planned_order_id: id,
                    part_id: part_id.clone(),
                    parent_planned_order_id: dem.parent_planned_order_id.clone(),
                    parent_part_id: dem.parent_part_id.clone(),
                    root_demand_id: dem.root_demand_id.clone(),
                    root_source: dem.root_source.clone(),
                    root_part_id: dem.root_part_id.clone(),
                    root_due_date: dem.root_due_date,
                    level: dem.level,
                    pegged_qty: take,
                });
            }
            if depleted {
                s_idx += 1;
            }
        }
    }

    // Merge links with identical `(planned_order_id, parent_planned_order_id, root_demand_id, level)`
    // so multi-lot pegging summaries stay compact and deterministic.
    let mut merged: Vec<PeggingLink> = Vec::new();
    for link in raw_links {
        if let Some(existing) = merged.iter_mut().find(|m| {
            m.planned_order_id == link.planned_order_id
                && m.parent_planned_order_id == link.parent_planned_order_id
                && m.root_demand_id == link.root_demand_id
                && m.level == link.level
        }) {
            existing.pegged_qty = existing
                .pegged_qty
                .checked_add(link.pegged_qty)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow merging pegging qty for planned order '{}'",
                        existing.planned_order_id
                    ))
                })?;
        } else {
            merged.push(link);
        }
    }
    Ok(merged)
}

#[allow(clippy::too_many_arguments)]
fn build_md04_list(
    part: &MrpPart,
    llc: u32,
    planning_date: NaiveDate,
    initial_on_hand: Decimal,
    receipts: &[ScheduledReceipt],
    demands: &[DemandSlot],
    planned_orders: &[PlannedOrder],
    exceptions: &[MrpException],
) -> ErpResult<Md04List> {
    let mut exc_by_ref: BTreeMap<&str, Vec<MrpExceptionKind>> = BTreeMap::new();
    for e in exceptions {
        let entry = exc_by_ref.entry(e.reference_id.as_str()).or_default();
        if !entry.contains(&e.kind) {
            entry.push(e.kind);
        }
    }

    struct RawEvent {
        date: NaiveDate,
        sort_rank: u8,
        kind: Md04ElementKind,
        reference_id: String,
        change_qty: Decimal,
    }

    let mut events: Vec<RawEvent> = Vec::new();
    for r in receipts {
        events.push(RawEvent {
            date: r.due_date,
            sort_rank: 1,
            kind: Md04ElementKind::ScheduledReceipt(r.source),
            reference_id: r.id.clone(),
            change_qty: r.qty,
        });
    }
    for d in demands {
        events.push(RawEvent {
            date: d.date,
            sort_rank: 2,
            kind: if d.is_independent {
                Md04ElementKind::IndependentDemand(d.source.clone())
            } else {
                Md04ElementKind::DependentDemand
            },
            reference_id: d.reference_id.clone(),
            change_qty: -d.qty,
        });
    }
    for plo in planned_orders {
        events.push(RawEvent {
            date: plo.due_date,
            sort_rank: 3,
            kind: Md04ElementKind::PlannedOrder(plo.kind.clone()),
            reference_id: plo.id.clone(),
            change_qty: plo.qty,
        });
    }

    events.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| a.sort_rank.cmp(&b.sort_rank))
            .then_with(|| a.reference_id.cmp(&b.reference_id))
    });

    let mut rows = Vec::with_capacity(events.len() + 1);
    let mut running = initial_on_hand;
    rows.push(Md04Row {
        date: planning_date,
        kind: Md04ElementKind::Stock,
        reference_id: "ON_HAND".into(),
        change_qty: initial_on_hand,
        available_qty: running,
        exception_kinds: exc_by_ref.get("INITIAL_STOCK").cloned().unwrap_or_default(),
    });

    for ev in events {
        running = running.checked_add(ev.change_qty).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow building MD04 running balance for part '{}'",
                part.part_id
            ))
        })?;
        let exc = exc_by_ref
            .get(ev.reference_id.as_str())
            .cloned()
            .unwrap_or_default();
        rows.push(Md04Row {
            date: ev.date,
            kind: ev.kind,
            reference_id: ev.reference_id,
            change_qty: ev.change_qty,
            available_qty: running,
            exception_kinds: exc,
        });
    }

    Ok(Md04List {
        part_id: part.part_id.clone(),
        plant: part.plant.clone(),
        llc,
        safety_stock: part.safety_stock,
        rows,
    })
}
