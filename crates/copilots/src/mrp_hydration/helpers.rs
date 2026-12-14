//! Helper conversions and targeted readers for live tenant MRP hydration.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, ErpResult, EventFilter, EventStore, PartId, PlantId,
};
use bomcad_master::{
    BomRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore, MrpLotSizing,
    MrpType as MasterMrpType, PlanningStrategy as MasterPlanningStrategy, PlantMrpSettings,
    RoutingRecord, SpecialProcurement, StoredEntity, WorkCenterRecord,
};
use bomcad_mrp::sap_extensions::{QuotaArrangement, QuotaArrangementItem};
use bomcad_mrp::{
    LotSizingPolicy, LotSizingRule, MakeOrBuyV2, MrpPartV2, MrpType, PlanningSegment,
    PlanningStrategy, PmBreakdownOutage,
};
use bomcad_ops::{
    Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterExtensions, WorkCenterId,
    WorkCenterKind,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use serde_json::Value;

pub(crate) fn is_non_stock_po_category(category: &str) -> bool {
    matches!(
        category.trim().to_ascii_lowercase().as_str(),
        "non_stock" | "n" | "service" | "d"
    )
}

pub(crate) fn ensure_master_schema(db: &TenantDb) -> ErpResult<()> {
    db.with_writer_tx(|tx| MasterStore::init_schema(tx))
}

pub(crate) fn list_all_master_stored<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<Vec<StoredEntity<T>>> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items);
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
}

pub(crate) fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<Vec<T>> {
    Ok(list_all_master_stored::<T>(db, company)?
        .into_iter()
        .map(|s| s.data)
        .collect())
}

pub(crate) fn pct_points_to_fraction(pct: Decimal) -> Decimal {
    (pct.max(Decimal::ZERO) / Decimal::from(100)).normalize()
}

fn map_master_mrp_type(mt: MasterMrpType, settings: &PlantMrpSettings) -> MrpType {
    match mt {
        MasterMrpType::PD => MrpType::Pd,
        MasterMrpType::VB => MrpType::VbReorderPoint {
            reorder_point: settings
                .reorder_point
                .unwrap_or(settings.safety_stock)
                .max(Decimal::ZERO),
        },
        MasterMrpType::ND => MrpType::NdNoPlanning,
    }
}

fn map_master_strategy(
    st: MasterPlanningStrategy,
    settings: &PlantMrpSettings,
) -> PlanningStrategy {
    match st {
        MasterPlanningStrategy::MakeToStock10 => PlanningStrategy::Mts10,
        MasterPlanningStrategy::MakeToOrder20 => PlanningStrategy::Mto20,
        MasterPlanningStrategy::PlanningWithFinalAssembly40 => {
            let bwd = settings.bwd_consumption_days.map(i64::from).unwrap_or(10);
            let fwd = settings.fwd_consumption_days.map(i64::from).unwrap_or(10);
            let mode = settings
                .consumption_mode
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase());
            let (backward_days, forward_days) = match mode.as_deref() {
                Some("1" | "backward" | "backward_only") => (bwd, 0),
                Some("3" | "forward" | "forward_only") => (0, fwd),
                Some("0" | "none") => (0, 0),
                _ => (bwd, fwd),
            };
            PlanningStrategy::PlanningWithFinalAssembly40 {
                backward_days,
                forward_days,
            }
        }
    }
}

fn map_master_lot_sizing(settings: &PlantMrpSettings) -> (LotSizingRule, LotSizingPolicy) {
    match settings.lot_sizing {
        MrpLotSizing::EX => (LotSizingRule::LotForLot, LotSizingPolicy::LotForLot),
        MrpLotSizing::FX => {
            let qty = settings.fixed_lot_size.unwrap_or(Decimal::ONE);
            if qty > Decimal::ZERO {
                (
                    LotSizingRule::FixedOrderQty(qty),
                    LotSizingPolicy::FixedOrderQty(qty),
                )
            } else {
                (LotSizingRule::LotForLot, LotSizingPolicy::LotForLot)
            }
        }
        MrpLotSizing::PK => {
            let mult = settings
                .rounding_value
                .or(settings.fixed_lot_size)
                .unwrap_or(Decimal::ONE);
            if mult > Decimal::ZERO {
                (
                    LotSizingRule::PackMultiple(mult),
                    LotSizingPolicy::PackMultiple(mult),
                )
            } else {
                (LotSizingRule::LotForLot, LotSizingPolicy::LotForLot)
            }
        }
        MrpLotSizing::WB => (LotSizingRule::PeriodOfSupply(5), LotSizingPolicy::WeeklyBucket),
        MrpLotSizing::MB => (
            LotSizingRule::PeriodOfSupply(20),
            LotSizingPolicy::MonthlyBucket,
        ),
        MrpLotSizing::HB => {
            let max_stock = settings
                .max_stock_level
                .or(settings.max_lot_size)
                .filter(|v| *v > Decimal::ZERO);
            match max_stock {
                Some(max_stock_level) => (
                    LotSizingRule::LotForLot,
                    LotSizingPolicy::ReplenishToMax { max_stock_level },
                ),
                None => (LotSizingRule::LotForLot, LotSizingPolicy::LotForLot),
            }
        }
    }
}

pub(crate) fn map_item_to_mrp_part(
    item: &ItemRecord,
    plant: &PlantId,
    settings: &PlantMrpSettings,
    has_bom_in_plant: bool,
) -> MrpPartV2 {
    let proc_type = settings
        .procurement_type
        .as_deref()
        .or(item.procurement_type.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase());

    let make_or_buy = match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => match &settings.source_plant {
            Some(src) if src != plant => MakeOrBuyV2::Transfer {
                source_plant: src.clone(),
                transit_days: settings
                    .planned_delivery_days
                    .unwrap_or(settings.lead_time_days),
            },
            _ => MakeOrBuyV2::Buy,
        },
        SpecialProcurement::Subcontract30 => MakeOrBuyV2::Buy,
        SpecialProcurement::Phantom50 => MakeOrBuyV2::Make,
        SpecialProcurement::None => match proc_type.as_deref() {
            Some("E") => MakeOrBuyV2::Make,
            Some("F") => MakeOrBuyV2::Buy,
            Some("X") => {
                if has_bom_in_plant {
                    MakeOrBuyV2::Make
                } else {
                    MakeOrBuyV2::Buy
                }
            }
            _ => match item.kind {
                ItemKind::Manufactured | ItemKind::Phantom => MakeOrBuyV2::Make,
                ItemKind::Purchased
                | ItemKind::RawBarStock
                | ItemKind::Service
                | ItemKind::NonInventory => {
                    if has_bom_in_plant {
                        MakeOrBuyV2::Make
                    } else {
                        MakeOrBuyV2::Buy
                    }
                }
            },
        },
    };

    let effective_lead_time_days = match make_or_buy {
        MakeOrBuyV2::Make => settings
            .in_house_production_days
            .unwrap_or(settings.lead_time_days),
        MakeOrBuyV2::Buy => settings
            .planned_delivery_days
            .unwrap_or(settings.lead_time_days),
        MakeOrBuyV2::Transfer { transit_days, .. } => transit_days,
    };

    let (lot_sizing_rule, lot_sizing_policy) = map_master_lot_sizing(settings);
    let mut part = MrpPartV2::new(
        item.id.clone(),
        plant.clone(),
        make_or_buy,
        effective_lead_time_days,
        item.standard_unit_cost_6dp,
    );
    part.safety_stock = settings.safety_stock.max(Decimal::ZERO);
    part.lot_sizing = lot_sizing_rule;
    part.lot_sizing_policy = Some(lot_sizing_policy);
    part.rounding_value = settings.rounding_value.filter(|v| *v > Decimal::ZERO);
    part.mrp_type = map_master_mrp_type(settings.mrp_type, settings);
    part.mrp_controller = (!settings.mrp_controller.trim().is_empty())
        .then(|| settings.mrp_controller.trim().to_string());
    part.planning_strategy = map_master_strategy(settings.planning_strategy, settings);
    part.min_lot_size = settings.min_lot_size.filter(|v| *v > Decimal::ZERO);
    part.max_lot_size = settings.max_lot_size.filter(|v| *v > Decimal::ZERO);
    part.safety_time_days = i64::from(settings.safety_time_days);
    part.gr_processing_days = i64::from(settings.gr_processing_days);
    part.planning_time_fence_days = i64::from(settings.planning_time_fence_days);
    part.assembly_scrap_pct = pct_points_to_fraction(settings.assembly_scrap_pct);
    part.is_phantom = matches!(item.kind, ItemKind::Phantom)
        || matches!(settings.special_procurement, SpecialProcurement::Phantom50);
    part.subcontract_vendor =
        if matches!(settings.special_procurement, SpecialProcurement::Subcontract30) {
            settings
                .preferred_vendor_id
                .as_ref()
                .map(|v| v.as_str().to_string())
                .or_else(|| Some("SUBCONTRACT".to_string()))
        } else {
            None
        };
    part.discontinuation_date = settings.discontinuation_date;
    part.followup_part = settings.followup_item_id.clone();
    part.min_remaining_shelf_life_days = item.min_remaining_shelf_life_days.unwrap_or(0);
    part
}

pub(crate) fn parse_planning_segment(raw: Option<&str>) -> PlanningSegment {
    match raw.map(str::trim) {
        None | Some("") | Some("plant_unrestricted") => PlanningSegment::PlantUnrestricted,
        Some(s) if s.starts_with("sales_order_mto:") => {
            PlanningSegment::SalesOrderMto(s.trim_start_matches("sales_order_mto:").to_string())
        }
        Some(s) if s.starts_with("project_wbs:") => {
            PlanningSegment::ProjectWbs(s.trim_start_matches("project_wbs:").to_string())
        }
        Some(s) if s.starts_with("subcontractor_o_stock:") => {
            PlanningSegment::SubcontractorOStock {
                vendor_id: s.trim_start_matches("subcontractor_o_stock:").to_string(),
            }
        }
        Some(s) => PlanningSegment::ProjectWbs(s.to_string()),
    }
}

fn alt_bom_sort_key(alt_bom: &str) -> (u8, String) {
    let trimmed = alt_bom.trim();
    if trimmed.is_empty() || trimmed == "01" || trimmed == "1" {
        (0, "01".to_string())
    } else {
        (1, trimmed.to_ascii_uppercase())
    }
}

pub(crate) fn select_active_boms_by_parent_plant(
    boms: &[BomRecord],
    planning_date: NaiveDate,
) -> BTreeMap<(PartId, PlantId), Vec<BomRecord>> {
    let mut grouped: BTreeMap<(PartId, PlantId), Vec<&BomRecord>> = BTreeMap::new();
    for bom in boms {
        if bom.valid_to.is_some_and(|vt| vt < planning_date) {
            continue;
        }
        grouped
            .entry((bom.parent_item_id.clone(), bom.plant_id.clone()))
            .or_default()
            .push(bom);
    }

    let mut selected: BTreeMap<(PartId, PlantId), Vec<BomRecord>> = BTreeMap::new();
    for (key, candidates) in grouped {
        let mut by_alt: BTreeMap<(u8, String), Vec<&BomRecord>> = BTreeMap::new();
        for bom in candidates {
            by_alt
                .entry(alt_bom_sort_key(&bom.alt_bom))
                .or_default()
                .push(bom);
        }
        let chosen_group = by_alt
            .iter()
            .find(|(_, group)| {
                group
                    .iter()
                    .any(|b| b.valid_from.is_none_or(|vf| planning_date >= vf))
            })
            .or_else(|| by_alt.iter().next())
            .map(|(_, g)| g.clone())
            .unwrap_or_default();

        let has_distinct_validity = chosen_group
            .iter()
            .any(|b| b.valid_from.is_some() || b.valid_to.is_some());
        let kept: Vec<BomRecord> = if has_distinct_validity {
            let mut dedup: BTreeMap<(Option<NaiveDate>, Option<NaiveDate>), &BomRecord> =
                BTreeMap::new();
            for bom in chosen_group {
                let win = (bom.valid_from, bom.valid_to);
                match dedup.get(&win) {
                    Some(prev) if prev.revision.as_str() >= bom.revision.as_str() => {}
                    _ => {
                        dedup.insert(win, bom);
                    }
                }
            }
            dedup.into_values().cloned().collect()
        } else {
            chosen_group
                .into_iter()
                .max_by(|a, b| {
                    a.revision
                        .as_str()
                        .cmp(b.revision.as_str())
                        .then_with(|| a.id.cmp(&b.id))
                })
                .into_iter()
                .cloned()
                .collect()
        };

        if !kept.is_empty() {
            selected.insert(key, kept);
        }
    }
    selected
}

pub(crate) fn bom_uses_date_effective_features(boms: &[BomRecord]) -> bool {
    if boms.len() > 1 {
        return true;
    }
    boms.iter().any(|b| {
        b.valid_from.is_some()
            || b.valid_to.is_some()
            || b.lines.iter().any(|l| {
                l.effective_from.is_some()
                    || l.effective_to.is_some()
                    || l.alt_group
                        .as_deref()
                        .is_some_and(|g| !g.trim().is_empty())
                    || l.usage_probability_pct.is_some()
            })
    })
}

fn parse_decimal_val(v: Option<&Value>) -> Option<Decimal> {
    match v {
        Some(Value::String(s)) => s.trim().parse::<Decimal>().ok(),
        Some(Value::Number(n)) => n.to_string().parse::<Decimal>().ok(),
        _ => None,
    }
}

pub(crate) fn parse_iso_date(raw: Option<&str>) -> Option<NaiveDate> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

pub(crate) fn parse_pm_outages(
    db: &TenantDb,
    company: &CompanyCode,
    planning_date: NaiveDate,
    store_override: Option<&dyn EventStore>,
    wc_effective_caps: &BTreeMap<String, u32>,
) -> ErpResult<Vec<PmBreakdownOutage>> {
    let store: &dyn EventStore = store_override.unwrap_or(db);
    let eq_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("pm".to_string()),
        event_type: Some("pm.equipment_registered".to_string()),
        ..Default::default()
    })?;
    let mut eq_meta: BTreeMap<String, (WorkCenterId, Decimal)> = BTreeMap::new();
    for ev in &eq_events {
        if let Some(eq) = ev.payload.get("equipment")
            && let (Some(eq_id), Some(wc_id)) = (
                eq.get("equipment_id").and_then(Value::as_str),
                eq.get("work_center_id").and_then(Value::as_str),
            )
        {
            let share =
                parse_decimal_val(eq.get("work_center_capacity_share")).unwrap_or(Decimal::ONE);
            eq_meta.insert(eq_id.to_string(), (WorkCenterId::new(wc_id), share));
        }
    }

    let compute_share = |wc_id: &WorkCenterId, eq_id: &str, est_dt_min: Option<u32>| -> Decimal {
        let eq_share = eq_meta
            .get(eq_id)
            .map(|(_, s)| *s)
            .unwrap_or(Decimal::ONE);
        let wc_cap = wc_effective_caps
            .get(wc_id.0.as_str())
            .copied()
            .unwrap_or(480)
            .max(1);
        match est_dt_min {
            Some(dt) if dt > 0 && dt < wc_cap => {
                let frac = (Decimal::from(dt) / Decimal::from(wc_cap)).min(Decimal::ONE);
                (eq_share * frac).min(Decimal::ONE)
            }
            _ => eq_share,
        }
    };

    if store_override.is_none() {
        let active_rows = db.query_pm_outages(company, None, true)?;
        let mut outages = Vec::new();
        for row in active_rows {
            if !row.active {
                continue;
            }
            let payload: Value = serde_json::from_str(&row.payload_json).unwrap_or(Value::Null);
            let inner = payload.get("order").unwrap_or(&payload);

            let start_dt = parse_iso_date(
                inner
                    .get("scheduled_start")
                    .or_else(|| inner.get("start_date"))
                    .and_then(Value::as_str),
            )
            .or_else(|| parse_iso_date(Some(&row.start_date)))
            .unwrap_or(planning_date);

            let est_dt_min = inner
                .get("estimated_downtime_minutes")
                .or_else(|| inner.get("downtime_minutes"))
                .or_else(|| payload.get("estimated_downtime_minutes"))
                .and_then(Value::as_u64)
                .map(|m| m.min(u32::MAX as u64) as u32)
                .or_else(|| {
                    row.duration_hours_str
                        .trim()
                        .parse::<Decimal>()
                        .ok()
                        .filter(|h| *h > Decimal::ZERO)
                        .and_then(|h| {
                            (h * Decimal::from(60))
                                .round_dp(0)
                                .to_string()
                                .parse::<u32>()
                                .ok()
                        })
                });

            let end_dt = parse_iso_date(
                inner
                    .get("scheduled_end")
                    .or_else(|| inner.get("end_date"))
                    .and_then(Value::as_str),
            )
            .unwrap_or_else(|| {
                let extra_days = est_dt_min.map(|m| i64::from(m / 1_440)).unwrap_or(0);
                start_dt + Duration::days(extra_days)
            });

            if end_dt < planning_date {
                continue;
            }

            let raw_wc = inner
                .get("work_center_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(row.work_center_id.as_str());
            if raw_wc.trim().is_empty() {
                continue;
            }
            let eq_id = inner
                .get("equipment_id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(row.equipment_id.as_str())
                .to_string();
            let wc_id = eq_meta
                .get(&eq_id)
                .map(|(w, _)| w.clone())
                .unwrap_or_else(|| WorkCenterId::new(raw_wc));
            let plant = (!row.plant.trim().is_empty()).then(|| PlantId::new(&row.plant));
            let kind = inner
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("breakdown");
            let description = inner
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("PM outage")
                .to_string();

            let share = compute_share(&wc_id, &eq_id, est_dt_min);
            outages.push(PmBreakdownOutage {
                order_id: row.outage_id,
                equipment_id: eq_id,
                work_center_id: wc_id,
                plant,
                start_date: start_dt.max(planning_date),
                end_date: end_dt,
                capacity_share: share,
                reduced_capacity_minutes: None,
                is_breakdown: kind == "breakdown",
                reason: description,
            });
        }
        return Ok(outages);
    }

    let pm_events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("pm".to_string()),
        ..Default::default()
    })?;

    struct LivePm {
        order_id: String,
        equipment_id: String,
        work_center_id: WorkCenterId,
        plant: Option<PlantId>,
        kind: String,
        status: String,
        start: NaiveDate,
        end: NaiveDate,
        est_min: Option<u32>,
        reason: String,
    }
    let mut orders: BTreeMap<String, LivePm> = BTreeMap::new();
    for ev in &pm_events {
        match ev.event_type.as_str() {
            "pm.order_created" | "pm.breakdown_reported" => {
                let inner = ev.payload.get("order").unwrap_or(&ev.payload);
                if let (Some(oid), Some(wc_s), Some(s_dt), Some(e_dt)) = (
                    inner
                        .get("order_id")
                        .and_then(Value::as_str)
                        .or(Some(ev.aggregate_id.as_str())),
                    inner.get("work_center_id").and_then(Value::as_str),
                    parse_iso_date(inner.get("scheduled_start").and_then(Value::as_str)),
                    parse_iso_date(inner.get("scheduled_end").and_then(Value::as_str)),
                ) {
                    let eq_id = inner
                        .get("equipment_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let plant = inner
                        .get("plant")
                        .and_then(Value::as_str)
                        .map(PlantId::new)
                        .or_else(|| ev.plant.clone());
                    let kind = inner
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or(if ev.event_type == "pm.breakdown_reported" {
                            "breakdown"
                        } else {
                            "preventive"
                        })
                        .to_string();
                    let status = inner
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("scheduled")
                        .to_string();
                    let est_min = inner
                        .get("estimated_downtime_minutes")
                        .or_else(|| inner.get("downtime_minutes"))
                        .and_then(Value::as_u64)
                        .map(|m| m.min(u32::MAX as u64) as u32);
                    let reason = inner
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("PM outage")
                        .to_string();
                    orders.insert(
                        oid.to_string(),
                        LivePm {
                            order_id: oid.to_string(),
                            equipment_id: eq_id,
                            work_center_id: WorkCenterId::new(wc_s),
                            plant,
                            kind,
                            status,
                            start: s_dt,
                            end: e_dt,
                            est_min,
                            reason,
                        },
                    );
                }
            }
            "pm.order_started" => {
                let oid = ev
                    .payload
                    .get("order_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.aggregate_id);
                if let Some(o) = orders.get_mut(oid) {
                    o.status = "in_progress".into();
                }
            }
            "pm.order_waiting_parts" => {
                let oid = ev
                    .payload
                    .get("order_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.aggregate_id);
                if let Some(o) = orders.get_mut(oid) {
                    o.status = "waiting_parts".into();
                }
            }
            "pm.order_completed" | "pm.breakdown_resolved" => {
                let oid = ev
                    .payload
                    .get("order_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.aggregate_id);
                if let Some(o) = orders.get_mut(oid) {
                    o.status = "completed".into();
                }
            }
            "pm.order_cancelled" => {
                let oid = ev
                    .payload
                    .get("order_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&ev.aggregate_id);
                if let Some(o) = orders.get_mut(oid) {
                    o.status = "cancelled".into();
                }
            }
            _ => {}
        }
    }

    let mut outages = Vec::new();
    for o in orders.into_values() {
        if !matches!(
            o.status.as_str(),
            "scheduled" | "in_progress" | "waiting_parts"
        ) || o.end < planning_date
        {
            continue;
        }
        let wc_id = eq_meta
            .get(&o.equipment_id)
            .map(|(w, _)| w.clone())
            .unwrap_or(o.work_center_id);
        let share = compute_share(&wc_id, &o.equipment_id, o.est_min);
        outages.push(PmBreakdownOutage {
            order_id: o.order_id,
            equipment_id: o.equipment_id,
            work_center_id: wc_id,
            plant: o.plant,
            start_date: o.start.max(planning_date),
            end_date: o.end,
            capacity_share: share,
            reduced_capacity_minutes: None,
            is_breakdown: o.kind == "breakdown",
            reason: o.reason,
        });
    }
    Ok(outages)
}

pub(crate) fn parse_quota_items_from_payload(payload_json: &str) -> Vec<QuotaArrangementItem> {
    let Ok(val) = serde_json::from_str::<Value>(payload_json) else {
        return Vec::new();
    };
    if let Ok(qa) = serde_json::from_value::<QuotaArrangement>(val.clone()) {
        return qa.items;
    }
    let arr_opt = val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| val.as_array());
    let Some(arr) = arr_opt else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        if let Ok(parsed) = serde_json::from_value::<QuotaArrangementItem>(item.clone()) {
            items.push(parsed);
            continue;
        }
        let Some(vendor_id) = item.get("vendor_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(quota_pct) =
            parse_decimal_val(item.get("quota_pct").or_else(|| item.get("pct")))
        else {
            continue;
        };
        let item_no = item
            .get("item_no")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or((idx + 1) as u32);
        items.push(QuotaArrangementItem {
            item_no,
            vendor_id: vendor_id.to_string(),
            quota_pct,
            quota_allocated_qty: parse_decimal_val(item.get("quota_allocated_qty"))
                .unwrap_or(Decimal::ZERO),
            quota_base_qty: parse_decimal_val(item.get("quota_base_qty")).unwrap_or(Decimal::ZERO),
        });
    }
    items
}

pub(crate) fn master_wc_to_ops(
    wc: &WorkCenterRecord,
    currency: Currency,
    calendar: BusinessCalendar,
) -> (WorkCenter, WorkCenterExtensions) {
    let ops_wc = WorkCenter {
        id: WorkCenterId::new(&wc.id),
        plant: wc.plant_id.clone(),
        name: wc.name.clone(),
        kind: WorkCenterKind::Cnc,
        daily_capacity_minutes: wc.daily_capacity_minutes.max(1),
        labor_rate_per_hr: wc.labor_rate_per_hr,
        machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
        currency,
        cost_center: None,
        calendar,
    };
    let ext = WorkCenterExtensions {
        alternate_wc_id: wc
            .alternate_wc_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        machine_count: wc.machine_count.max(1),
        shifts_per_day: wc.shifts_per_day.max(1),
        setup_rate_per_hr: wc.setup_rate_per_hr,
    };
    (ops_wc, ext)
}

pub(crate) fn master_routing_to_ops(rt: &RoutingRecord) -> Routing {
    let mut ops: Vec<RoutingOperation> = rt
        .ops
        .iter()
        .map(|op| RoutingOperation {
            seq: op.op_seq,
            work_center_id: WorkCenterId::new(&op.work_center_id),
            description: op.name.clone(),
            setup_minutes: op.setup_minutes,
            run_minutes_per_unit: op.run_minutes_per_unit,
            queue_minutes: Decimal::ZERO,
            linked_plate_or_guide: None,
        })
        .collect();
    ops.sort_by_key(|o| o.seq);
    Routing {
        id: RoutingId::new(&rt.id),
        part_id: rt.item_id.clone(),
        revision: rt.revision.clone(),
        plant: rt.plant_id.clone(),
        operations: ops,
    }
}

