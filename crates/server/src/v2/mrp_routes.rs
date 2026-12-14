//! Live Multi-Plant MRP II (`MD04` / `MD07`), Finite-Capacity APS (`CM25`), Multi-Level Pegging,
//! Persistent Exception Triage & One-Click Execution (`OMDU`), Forked What-If Simulation, and
//! Planned Order Lifecycle (`Firm` / `Unfirm` / `Split` / `Convert` / `Batch-Convert`) routes
//! under `/api/v2/tenants/{tenant}/mrp/*`.
//!
//! Zero frozen boot snapshots: every call hydrates live from `TenantDb` (`StockLedger` across
//! `Unrestricted`, `ProjectQStock`, `SalesOrderEStock`, `AtSubcontractor` O-stock, `InTransit`,
//! plus `vfdat`/`hsdat` batch shelf-life dates; `proj_stos`, `mrp_pirs`, `mrp_source_lists`,
//! `mrp_quota_arrangements`, `proj_pm_outages`, and `EventStore` `po.*`/`wo.*`/`so.*`/`pm.*`)
//! and `MasterStore` (`ItemRecord`, `BomRecord`, `RoutingRecord`, `WorkCenterRecord`,
//! `SalesOrderRecord`, `PurchaseOrderRecord`, `PurchaseRequisitionRecord`, `WorkOrderRecord`,
//! `PlannedOrderRecord`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, EventEnvelope, EventFilter, EventStore,
    InMemoryEventStore, PartId, Permission, PlantId, Qty, Revision, StorageLocation, Unit,
    VendorId, WbsId,
};
use bomcad_ledger::{StockBucket, StockLedger};
use bomcad_master::{
    BomRecord, CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore,
    MrpLotSizing, MrpType as MasterMrpType, PlannedOrderKind as MasterPlannedOrderKind,
    PlannedOrderRecord, PlannedOrderStatus, PlanningStrategy as MasterPlanningStrategy,
    PlantMrpSettings, PlantRecord, PoExpediteNoteRecord, PoLineRecord, PurchaseOrderRecord,
    PurchaseOrderStatus, PurchaseRequisitionRecord, PurchaseRequisitionStatus, RoutingRecord,
    SalesOrderRecord, SalesOrderStatus, SpecialProcurement, StoredEntity, WorkCenterRecord,
    WorkOrderComponentRecord, WorkOrderRecord, WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mrp::sap_extensions::{
    BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
    SourceListEntry,
};
use bomcad_mrp::{
    ApsConfig, ApsSchedule, DemandSource, DependentReservation, IndependentDemand, LotSizingPolicy,
    LotSizingRule, MakeOrBuyV2, Md04ElementKind, Md04List, MrpOutput, MrpPartV2, MrpType,
    MrpV2Input, PeggingLink, PlannedOrder, PlannedOrderKind, PlanningSegment, PlanningStrategy,
    PlantBomEdge, PlantPartKey, PmBreakdownOutage, ScheduledReceipt, SupplySource, WhatIfDelta,
    build_md07_cockpit, filter_mrp_output_by_plant, run_mrp_v2, run_what_if_v2_diff_with_aps,
    schedule_finite_capacity, trace_supply_to_root_demands,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    SubcontractOperation, WorkCenter, WorkCenterExtensions, WorkCenterId, WorkCenterKind,
    WorkOrder, WorkOrderId, WorkOrderStatus,
};
use bomcad_platform_db::{MrpExceptionTriageRow, StoRow, TenantDb};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_sales::{SalesOrder, SalesOrderStatus as CoreSalesOrderStatus};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::v2::finance_routes::{enforce_tenant_read, enforce_tenant_write, resolve_company_code};
use crate::v2::middleware::{
    ApiV2Err, ApiV2Result, authenticate_for_tenant, created_v2, map_erp_err_v2, ok_v2,
    parse_json_body,
};
use crate::v2::state::V2State;

// ============================================================================
// Live TenantDb + MasterStore -> MrpV2Input & ApsConfig Hydration
// ============================================================================

pub(crate) struct HydratedTenantMrp {
    pub company: CompanyCode,
    pub default_plant: PlantId,
    pub currency: Currency,
    pub mrp_v2: MrpV2Input,
    pub aps_config: Option<ApsConfig>,
    pub pm_outages: Vec<PmBreakdownOutage>,
    pub excluded_q_stock_count: usize,
    pub items_by_id: BTreeMap<PartId, ItemRecord>,
    pub master_pos: Vec<PurchaseOrderRecord>,
    #[allow(dead_code)]
    pub master_sos: Vec<SalesOrderRecord>,
    pub master_wcs: Vec<WorkCenterRecord>,
    pub master_routings: Vec<RoutingRecord>,
    pub active_boms: BTreeMap<(PartId, PlantId), Vec<BomRecord>>,
    pub plants: Vec<PlantRecord>,
    pub wo_priority_by_id: BTreeMap<String, (String, bool)>,
    pub cm25_wc_overrides: BTreeMap<(String, u32), WorkCenterId>,
}

fn is_non_stock_po_category(category: &str) -> bool {
    let c = category.trim().to_ascii_lowercase();
    matches!(c.as_str(), "non_stock" | "n" | "service" | "d")
}

fn list_all_master_stored<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<StoredEntity<T>>, ApiV2Err> {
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
    .map_err(map_erp_err_v2)
}

fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Result<Vec<T>, ApiV2Err> {
    Ok(list_all_master_stored::<T>(db, company)?
        .into_iter()
        .map(|s| s.data)
        .collect())
}

/// Converts percentage-point scrap values stored in `MasterStore` (e.g. `0.5` = `0.5%`,
/// `2.5` = `2.5%`, `10` = `10%`) strictly into a decimal fraction (`0.005`, `0.025`, `0.10`).
fn pct_points_to_fraction(pct: Decimal) -> Decimal {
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
                Some("2" | "4" | "backward_forward" | "forward_backward") | None => (bwd, fwd),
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

fn build_mrp_part_v2(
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

fn parse_planning_segment(raw: Option<&str>) -> PlanningSegment {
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

/// Selects the active/primary `alt_bom` per `(parent_item_id, plant_id)` so alternate BOMs are
/// NEVER exploded simultaneously. Preserves time-phased revision cutovers sharing that `alt_bom`.
fn select_active_boms_by_parent_plant(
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
        // Group by normalized alt_bom and prefer an alt_bom that has an entry active on planning_date,
        // breaking ties by primary alt_bom rank ("01"/"" first, then lexicographic).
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

        // If multiple records in the chosen alt_bom have identical validity windows (no date-effective
        // split), keep only the latest revision so we never duplicate edges.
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

fn bom_uses_date_effective_features(boms: &[BomRecord]) -> bool {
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

fn parse_iso_date(raw: Option<&str>) -> Option<NaiveDate> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

fn parse_pm_outages_targeted(
    db: &TenantDb,
    company: &CompanyCode,
    planning_date: NaiveDate,
    store_override: Option<&dyn EventStore>,
    wc_effective_caps: &BTreeMap<String, u32>,
) -> Result<Vec<PmBreakdownOutage>, ApiV2Err> {
    // 1. Read equipment capacity-share metadata (small scoped query on `pm.equipment_registered`).
    let store: &dyn EventStore = store_override.unwrap_or(db);
    let eq_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("pm".to_string()),
            event_type: Some("pm.equipment_registered".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut eq_meta: BTreeMap<String, (WorkCenterId, Decimal)> = BTreeMap::new();
    for ev in &eq_events {
        if let Some(eq) = ev.payload.get("equipment")
            && let (Some(eq_id), Some(wc_id)) = (
                eq.get("equipment_id").and_then(Value::as_str),
                eq.get("work_center_id").and_then(Value::as_str),
            )
        {
            let share = parse_decimal_val(eq.get("work_center_capacity_share"))
                .unwrap_or(Decimal::ONE);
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
        // Fast indexed path: read directly from `proj_pm_outages` (ZERO EventFilter::default() scan!).
        let active_rows = db
            .query_pm_outages(company, None, true)
            .map_err(map_erp_err_v2)?;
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
                        .and_then(|h| (h * Decimal::from(60)).round_dp(0).to_string().parse::<u32>().ok())
                });

            let end_dt = parse_iso_date(
                inner
                    .get("scheduled_end")
                    .or_else(|| inner.get("end_date"))
                    .and_then(Value::as_str),
            )
            .unwrap_or_else(|| {
                let extra_days = est_dt_min
                    .map(|m| i64::from(m / 1_440))
                    .unwrap_or(0);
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

    // Forked in-memory store path: scoped strictly to `aggregate_type = "pm"` for `company`.
    let pm_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("pm".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;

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
        if !matches!(o.status.as_str(), "scheduled" | "in_progress" | "waiting_parts")
            || o.end < planning_date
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

fn parse_quota_items_from_payload(payload_json: &str) -> Vec<QuotaArrangementItem> {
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

fn master_wc_to_ops(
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

fn master_routing_to_ops(rt: &RoutingRecord) -> Routing {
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

pub(crate) fn hydrate_live_tenant_mrp(
    db: &TenantDb,
    company: &CompanyCode,
    requested_plant: Option<&str>,
    planning_date: NaiveDate,
    store_override: Option<&dyn EventStore>,
) -> Result<HydratedTenantMrp, ApiV2Err> {
    let store: &dyn EventStore = store_override.unwrap_or(db);
    let plan_year = planning_date.year();

    let company_rec = db
        .with_reader(|conn| {
            Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
        })
        .map_err(map_erp_err_v2)?;
    let currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);

    let plants = list_all_master::<PlantRecord>(db, company)?;
    let default_plant = requested_plant
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

    let mut plant_calendars: BTreeMap<PlantId, BusinessCalendar> = BTreeMap::new();
    for pl in &plants {
        let cal = BusinessCalendar::from_code(&pl.calendar_code, &pl.country_iso2, plan_year);
        plant_calendars.insert(pl.plant_id.clone(), cal);
    }
    let default_calendar = plant_calendars
        .get(&default_plant)
        .cloned()
        .unwrap_or_else(|| BusinessCalendar::from_code("STD", "", plan_year));

    let items = list_all_master::<ItemRecord>(db, company)?;
    let boms = list_all_master::<BomRecord>(db, company)?;
    let master_sos = list_all_master::<SalesOrderRecord>(db, company)?;
    let master_pos_stored = list_all_master_stored::<PurchaseOrderRecord>(db, company)?;
    let master_wos_stored = list_all_master_stored::<WorkOrderRecord>(db, company)?;
    let master_prs = list_all_master::<PurchaseRequisitionRecord>(db, company)?;
    let master_plos = list_all_master::<PlannedOrderRecord>(db, company)?;
    let master_wcs = list_all_master::<WorkCenterRecord>(db, company)?;
    let master_routings = list_all_master::<RoutingRecord>(db, company)?;

    let master_pos: Vec<PurchaseOrderRecord> = master_pos_stored
        .iter()
        .map(|s| s.data.clone())
        .collect();

    let mut mrp_v2 = MrpV2Input::new(planning_date, default_calendar.clone());
    mrp_v2.isolate_wbs_segments = true;
    mrp_v2.plant_calendars = plant_calendars.clone();

    // 1. Active/primary `alt_bom` selection + Date-effective / ALPGR / By-product BOM edges.
    let active_boms = select_active_boms_by_parent_plant(&boms, planning_date);
    let mut bom_parents_by_plant: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    let mut phantom_children_from_bom: BTreeSet<(PartId, PlantId)> = BTreeSet::new();

    for ((parent_id, plant_id), bom_list) in &active_boms {
        bom_parents_by_plant.insert((parent_id.clone(), plant_id.clone()));
        let use_date_effective = bom_uses_date_effective_features(bom_list);

        for bom in bom_list {
            let base_qty = if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            };
            for (idx, line) in bom.lines.iter().enumerate() {
                if line.is_optional || line.qty_per.is_zero() {
                    continue;
                }
                if line.is_phantom {
                    phantom_children_from_bom
                        .insert((line.component_item_id.clone(), bom.plant_id.clone()));
                }
                let raw_qty = (line.qty_per / base_qty).normalize();
                let effective_qty = if line.is_by_product && raw_qty > Decimal::ZERO {
                    -raw_qty
                } else {
                    raw_qty
                };
                let scrap_rate = if effective_qty < Decimal::ZERO {
                    Decimal::ZERO
                } else {
                    pct_points_to_fraction(line.component_scrap_pct)
                };

                if use_date_effective {
                    let eff_from = line.effective_from.or(bom.valid_from);
                    let eff_to = line.effective_to.or(bom.valid_to);
                    let alt_group = line
                        .alt_group
                        .as_deref()
                        .map(str::trim)
                        .filter(|g| !g.is_empty())
                        .map(ToOwned::to_owned);
                    mrp_v2.date_effective_bom.push(DateEffectiveBomEdge {
                        plant: bom.plant_id.clone(),
                        parent: bom.parent_item_id.clone(),
                        child: line.component_item_id.clone(),
                        item_no: Some(format!("{:04}", (idx + 1) * 10)),
                        qty_per: effective_qty,
                        scrap_rate,
                        valid_from: eff_from,
                        valid_to: eff_to,
                        is_phantom: line.is_phantom,
                        alt_item_group: alt_group,
                        alt_priority: Some((idx + 1) as u32),
                        alt_strategy: None,
                        usage_prob_pct: line.usage_probability_pct,
                        eco_number: None,
                    });
                } else {
                    mrp_v2.plant_bom_edges.push(PlantBomEdge {
                        plant: bom.plant_id.clone(),
                        parent: bom.parent_item_id.clone(),
                        child: line.component_item_id.clone(),
                        qty_per: effective_qty,
                        scrap_rate,
                    });
                }
            }
        }
    }

    // 2. Items + plant MRP 1-4 parameters -> MrpPartV2.
    let mut items_by_id: BTreeMap<PartId, ItemRecord> = BTreeMap::new();
    let mut registered_part_plants: BTreeSet<(PartId, PlantId)> = BTreeSet::new();
    for item in items {
        if item.plant_mrp.is_empty() {
            let plant = default_plant.clone();
            let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
            let mut part = build_mrp_part_v2(&item, &plant, &PlantMrpSettings::default(), has_bom);
            if phantom_children_from_bom.contains(&(item.id.clone(), plant.clone())) {
                part.is_phantom = true;
            }
            mrp_v2.parts.push(part);
            registered_part_plants.insert((item.id.clone(), plant));
        } else {
            for (plant_str, settings) in &item.plant_mrp {
                let plant = PlantId::new(plant_str);
                if let Some(cal_code) = settings
                    .planning_calendar
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    mrp_v2
                        .plant_calendars
                        .entry(plant.clone())
                        .or_insert_with(|| BusinessCalendar::from_code(cal_code, "", plan_year));
                }
                let has_bom = bom_parents_by_plant.contains(&(item.id.clone(), plant.clone()));
                let mut part = build_mrp_part_v2(&item, &plant, settings, has_bom);
                if phantom_children_from_bom.contains(&(item.id.clone(), plant.clone())) {
                    part.is_phantom = true;
                }
                mrp_v2.parts.push(part);
                registered_part_plants.insert((item.id.clone(), plant));
            }
        }
        items_by_id.insert(item.id.clone(), item);
    }

    // Ensure every part referenced in a BOM (static or date-effective) exists in `mrp_v2.parts`.
    let mut ensure_part_in_plant = |pid: &PartId, plant: &PlantId, is_parent: bool| {
        if registered_part_plants.insert((pid.clone(), plant.clone())) {
            if let Some(item) = items_by_id.get(pid) {
                let settings = item
                    .plant_mrp
                    .get(plant.as_str())
                    .cloned()
                    .unwrap_or_default();
                let mut part = build_mrp_part_v2(item, plant, &settings, is_parent);
                if phantom_children_from_bom.contains(&(pid.clone(), plant.clone())) {
                    part.is_phantom = true;
                }
                mrp_v2.parts.push(part);
            } else {
                let mut part = MrpPartV2::new(
                    pid.clone(),
                    plant.clone(),
                    if is_parent {
                        MakeOrBuyV2::Make
                    } else {
                        MakeOrBuyV2::Buy
                    },
                    5,
                    Decimal::ZERO,
                );
                if phantom_children_from_bom.contains(&(pid.clone(), plant.clone())) {
                    part.is_phantom = true;
                }
                mrp_v2.parts.push(part);
            }
        }
    };
    for edge in &mrp_v2.plant_bom_edges {
        ensure_part_in_plant(&edge.parent, &edge.plant, true);
        ensure_part_in_plant(&edge.child, &edge.plant, false);
    }
    for edge in &mrp_v2.date_effective_bom {
        ensure_part_in_plant(&edge.parent, &edge.plant, true);
        ensure_part_in_plant(&edge.child, &edge.plant, false);
    }

    // 3. Live StockLedger + `proj_stock_positions` batch dates (`vfdat`/`hsdat`) across ALL buckets:
    //    - `Unrestricted` -> `plant_initial_stock` (+ FEFO `batch_stock` when batch `vfdat` present)
    //    - `ProjectQStock(wbs)` -> isolated `segment_initial_stock` (NEVER in `plant_initial_stock`)
    //    - `SalesOrderEStock { sales_order_id }` -> isolated `segment_initial_stock`
    //    - `AtSubcontractor { vendor_id }` -> `subcontractor_stock` (O-stock for `SOBSL=30`)
    //    - `InTransit` -> `in_transit_stock` (for `SOBSL=40`, reconciled against open `proj_stos`)
    //    - `Quarantine` / `Blocked` / `VendorConsignmentKStock` / `CustomerReturns` -> strictly excluded!
    let ledger = StockLedger::project(store, company).map_err(map_erp_err_v2)?;
    let mut proj_vfdat_map: BTreeMap<(PlantId, PartId, String), NaiveDate> = BTreeMap::new();
    if let Ok(proj_rows) = db.query_stock_positions(company, None, None) {
        for r in proj_rows {
            if let Some(vfdat) = parse_iso_date(r.vfdat.as_deref()) {
                proj_vfdat_map.insert(
                    (PlantId::new(&r.plant), PartId::new(&r.part_id), r.lot_id),
                    vfdat,
                );
            }
        }
    }
    for ((co, pl, pid, lot), dates) in &ledger.batch_dates {
        if co == company
            && let Some(vfdat) = dates.vfdat
        {
            proj_vfdat_map.insert((pl.clone(), pid.clone(), lot.0.clone()), vfdat);
        }
    }

    let mut excluded_q_stock_count = 0usize;
    let mut unrestricted_batch_candidates: BTreeMap<(PartId, PlantId), Vec<BatchExpiryRecord>> =
        BTreeMap::new();
    let mut nodes_with_vfdat: BTreeSet<(PartId, PlantId)> = BTreeSet::new();

    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO {
            continue;
        }
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                let node = (pos.key.part_id.clone(), pos.key.plant.clone());
                *mrp_v2
                    .plant_initial_stock
                    .entry(node.clone())
                    .or_insert(Decimal::ZERO) += pos.on_hand;

                let lot_str = pos
                    .key
                    .lot_id
                    .as_ref()
                    .map(|l| l.0.clone())
                    .unwrap_or_default();
                let vfdat = if !lot_str.is_empty() {
                    proj_vfdat_map
                        .get(&(pos.key.plant.clone(), pos.key.part_id.clone(), lot_str.clone()))
                        .copied()
                } else {
                    proj_vfdat_map
                        .get(&(pos.key.plant.clone(), pos.key.part_id.clone(), String::new()))
                        .copied()
                };
                if vfdat.is_some() {
                    nodes_with_vfdat.insert(node.clone());
                }
                let batch_id = if !lot_str.is_empty() {
                    lot_str
                } else {
                    format!("UNLOT-{}", pos.key.storage_location.as_str())
                };
                unrestricted_batch_candidates
                    .entry(node)
                    .or_default()
                    .push(BatchExpiryRecord {
                        part_id: pos.key.part_id.clone(),
                        plant: pos.key.plant.clone(),
                        storage_location: pos.key.storage_location.as_str().to_string(),
                        batch_id,
                        unrestricted_qty: pos.on_hand,
                        quality_qty: Decimal::ZERO,
                        blocked_qty: Decimal::ZERO,
                        vfdat,
                        heat_lot: None,
                        mill_cert_url: None,
                    });
            }
            StockBucket::ProjectQStock(wbs) => {
                excluded_q_stock_count += 1;
                let seg_key = PlantPartKey::project_wbs(
                    pos.key.part_id.clone(),
                    pos.key.plant.clone(),
                    wbs.as_str(),
                );
                *mrp_v2
                    .segment_initial_stock
                    .entry(seg_key)
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::SalesOrderEStock { sales_order_id } => {
                let seg_key = PlantPartKey::sales_order(
                    pos.key.part_id.clone(),
                    pos.key.plant.clone(),
                    sales_order_id.as_str(),
                );
                *mrp_v2
                    .segment_initial_stock
                    .entry(seg_key)
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::AtSubcontractor { vendor_id } => {
                *mrp_v2
                    .subcontractor_stock
                    .entry((
                        pos.key.part_id.clone(),
                        pos.key.plant.clone(),
                        vendor_id.clone(),
                    ))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::InTransit => {
                *mrp_v2
                    .in_transit_stock
                    .entry((pos.key.part_id.clone(), pos.key.plant.clone()))
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
            StockBucket::Quarantine
            | StockBucket::Blocked
            | StockBucket::VendorConsignmentKStock { .. }
            | StockBucket::CustomerReturns => {}
        }
    }

    // For every `(part, plant)` carrying at least one batch `vfdat`, pass ALL unrestricted positions
    // for that node into `mrp_v2.batch_stock` so FEFO shelf-life netting preserves non-expiring stock too.
    for node in nodes_with_vfdat {
        if let Some(batches) = unrestricted_batch_candidates.remove(&node) {
            mrp_v2.batch_stock.extend(batches);
        }
    }

    // 4. Live open Purchase Orders (`EventStore po.*` merged with `MasterStore PurchaseOrderRecord`
    //    using latest update timestamp so `PUT /master/purchase-orders/{id}` and `po.rescheduled`
    //    are NEVER shadowed or dropped, and received quantities never double-count!).
    let master_po_by_id: BTreeMap<String, &StoredEntity<PurchaseOrderRecord>> = master_pos_stored
        .iter()
        .map(|s| (s.data.id.clone(), s))
        .collect();
    let mut seen_po_ids: BTreeSet<String> = BTreeSet::new();
    let po_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut po_last_event_at: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for ev in &po_events {
        let entry = po_last_event_at
            .entry(ev.aggregate_id.clone())
            .or_insert(ev.recorded_at);
        if ev.recorded_at > *entry {
            *entry = ev.recorded_at;
        }
    }
    for (po_id, last_ev_at) in &po_last_event_at {
        if let Ok(po) = PurchaseOrder::replay_from_store_for_company(store, company, po_id) {
            seen_po_ids.insert(po.id.clone());
            let master_stored = master_po_by_id.get(&po.id).copied();
            let master_closed = master_stored.is_some_and(|m| {
                matches!(
                    m.data.status,
                    PurchaseOrderStatus::Cancelled
                        | PurchaseOrderStatus::Closed
                        | PurchaseOrderStatus::Received
                )
            });
            if master_closed
                || !matches!(
                    po.status,
                    PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
                )
            {
                continue;
            }
            let master_is_newer = master_stored.is_some_and(|m| m.updated_at > *last_ev_at);
            for line in &po.lines {
                let m_line = master_stored.and_then(|m| {
                    m.data
                        .lines
                        .iter()
                        .find(|ml| ml.line_no == line.line_no || ml.item_id == line.part_id)
                });
                if m_line.is_some_and(|ml| is_non_stock_po_category(&ml.item_category)) {
                    continue;
                }
                let ordered = if master_is_newer {
                    m_line.map(|ml| ml.qty_ordered).unwrap_or(line.ordered_qty)
                } else {
                    line.ordered_qty
                };
                let received = m_line
                    .map(|ml| ml.qty_received.max(line.received_qty))
                    .unwrap_or(line.received_qty);
                let open_qty = (ordered - received).max(Decimal::ZERO);
                if open_qty <= Decimal::ZERO {
                    continue;
                }
                let due_date = if master_is_newer {
                    m_line
                        .and_then(|ml| ml.vendor_confirmed_date.or(ml.vendor_promise_date))
                        .or_else(|| {
                            master_stored
                                .and_then(|m| m.data.vendor_confirmed_date.or(m.data.expected_date))
                        })
                        .or(line.expected_delivery)
                        .unwrap_or(planning_date)
                } else {
                    line.expected_delivery
                        .or_else(|| {
                            m_line.and_then(|ml| ml.vendor_confirmed_date.or(ml.vendor_promise_date))
                        })
                        .or_else(|| {
                            master_stored
                                .and_then(|m| m.data.vendor_confirmed_date.or(m.data.expected_date))
                        })
                        .unwrap_or(planning_date)
                };
                let rcpt_id = format!("{}-L{}", po.id, line.line_no);
                if let Some(ref wbs) = line.wbs_id {
                    mrp_v2.receipt_segments.insert(
                        rcpt_id.clone(),
                        PlanningSegment::ProjectWbs(wbs.as_str().to_string()),
                    );
                }
                mrp_v2.scheduled_receipts.push(ScheduledReceipt {
                    id: rcpt_id,
                    part_id: line.part_id.clone(),
                    plant: po.plant.clone(),
                    source: SupplySource::PurchaseOrder,
                    due_date,
                    qty: open_qty,
                });
            }
        }
    }
    for po in &master_pos {
        if seen_po_ids.contains(&po.id) {
            continue;
        }
        if !matches!(
            po.status,
            PurchaseOrderStatus::Draft
                | PurchaseOrderStatus::Issued
                | PurchaseOrderStatus::PartiallyReceived
        ) {
            continue;
        }
        for line in &po.lines {
            if is_non_stock_po_category(&line.item_category) {
                continue;
            }
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            mrp_v2.scheduled_receipts.push(ScheduledReceipt {
                id: format!("{}-L{}", po.id, line.line_no),
                part_id: line.item_id.clone(),
                plant: po.plant_id.clone(),
                source: SupplySource::PurchaseOrder,
                due_date: line
                    .vendor_confirmed_date
                    .or(line.vendor_promise_date)
                    .or(po.vendor_confirmed_date)
                    .or(po.expected_date)
                    .unwrap_or(planning_date),
                qty: open_qty,
            });
        }
    }

    // 5. Live open Purchase Requisitions (`PurchaseRequisitionRecord`) so converting a planned order
    //    to PR (`MD14`) NEVER regenerates a duplicate planned order on the next MD04 run!
    let plo_segment_by_id: BTreeMap<&str, &str> = master_plos
        .iter()
        .filter_map(|p| p.segment.as_deref().map(|s| (p.id.as_str(), s)))
        .collect();
    for pr in &master_prs {
        if !matches!(
            pr.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) || pr.converted_po_id.is_some()
            || pr.qty <= Decimal::ZERO
            || is_non_stock_po_category(&pr.item_category)
            || pr.item_id.as_str().trim().is_empty()
        {
            continue;
        }
        if let Some(ref src_plo) = pr.source_planned_order_id
            && let Some(&seg_str) = plo_segment_by_id.get(src_plo.as_str())
        {
            let seg = parse_planning_segment(Some(seg_str));
            if !seg.is_unrestricted() {
                mrp_v2.receipt_segments.insert(pr.id.clone(), seg);
            }
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: pr.id.clone(),
            part_id: pr.item_id.clone(),
            plant: pr.plant_id.clone(),
            source: SupplySource::PurchaseRequisition,
            due_date: pr.needed_date,
            qty: pr.qty,
        });
    }

    // 6. Live open Stock Transfer Orders (`proj_stos`) + reconcile with `in_transit_stock` so
    //    in-transit stock is never double-counted alongside open STO receipts!
    let sto_rows = db.list_stos(company, None, None).map_err(map_erp_err_v2)?;
    for sto in &sto_rows {
        let st_lower = sto.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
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
        let part_id = PartId::new(&sto.part_id);
        let recv_plant = PlantId::new(&sto.receiving_plant);
        let sup_plant = PlantId::new(&sto.supplying_plant);
        let due_date = parse_iso_date(sto.due_date.as_deref()).unwrap_or(planning_date);
        let seg = parse_planning_segment(sto.segment.as_deref());
        if !seg.is_unrestricted() {
            mrp_v2.receipt_segments.insert(sto.sto_id.clone(), seg.clone());
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: sto.sto_id.clone(),
            part_id: part_id.clone(),
            plant: recv_plant.clone(),
            source: SupplySource::StockTransferOrder,
            due_date,
            qty: open_qty,
        });
        if effective_in_transit > Decimal::ZERO
            && let Some(it_qty) = mrp_v2
                .in_transit_stock
                .get_mut(&(part_id.clone(), recv_plant.clone()))
        {
            *it_qty = (*it_qty - effective_in_transit).max(Decimal::ZERO);
        }
        let unshipped = (open_qty - effective_in_transit).max(Decimal::ZERO);
        if unshipped > Decimal::ZERO && sup_plant != recv_plant {
            let transit_days = items_by_id
                .get(&part_id)
                .and_then(|i| i.plant_mrp.get(recv_plant.as_str()))
                .map(|s| i64::from(s.lead_time_days))
                .unwrap_or(0);
            let cal = mrp_v2
                .plant_calendars
                .get(&sup_plant)
                .unwrap_or(&mrp_v2.calendar);
            let ship_date = if transit_days > 0 {
                cal.sub_working_days(due_date, transit_days)
            } else {
                due_date
            };
            mrp_v2.wo_reservations.push(DependentReservation {
                reservation_id: format!("STO-SHIP-{}", sto.sto_id),
                work_order_id: sto.sto_id.clone(),
                part_id,
                plant: sup_plant,
                segment: seg,
                required_date: ship_date,
                open_qty: unshipped,
            });
        }
    }
    mrp_v2.in_transit_stock.retain(|_, q| *q > Decimal::ZERO);

    // 7. Live open Work Orders (`EventStore wo.*` + `MasterStore WorkOrderRecord`) + `RESB`
    //    component reservations + live `open_work_orders` for `ApsConfig`!
    let mut ops_replay = OpsEngine::new("v2-mrp-hydrate");
    ops_replay
        .replay_orders_from_store(store, Some(company))
        .map_err(map_erp_err_v2)?;
    let wo_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("wo".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let mut wo_last_event_at: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
    for ev in &wo_events {
        let entry = wo_last_event_at
            .entry(ev.aggregate_id.clone())
            .or_insert(ev.recorded_at);
        if ev.recorded_at > *entry {
            *entry = ev.recorded_at;
        }
    }

    let master_wo_by_id: BTreeMap<String, &StoredEntity<WorkOrderRecord>> = master_wos_stored
        .iter()
        .map(|s| (s.data.id.clone(), s))
        .collect();
    let wo_priority_by_id: BTreeMap<String, (String, bool)> = master_wos_stored
        .iter()
        .map(|s| {
            let is_rush = s.data.is_rush || s.data.priority.eq_ignore_ascii_case("rush");
            let priority = if is_rush {
                "rush".to_string()
            } else if s.data.priority.trim().is_empty() {
                "normal".to_string()
            } else {
                s.data.priority.clone()
            };
            (s.data.id.clone(), (priority, is_rush))
        })
        .collect();
    let mut seen_wo_ids: BTreeSet<String> = BTreeSet::new();
    let mut open_work_orders: Vec<WorkOrder> = Vec::new();

    for (wo_id_key, wo) in ops_replay.work_orders() {
        seen_wo_ids.insert(wo_id_key.0.clone());
        let master_stored = master_wo_by_id.get(&wo_id_key.0).copied();
        let master_closed = master_stored.is_some_and(|m| {
            matches!(
                m.data.status,
                MasterWorkOrderStatus::Completed
                    | MasterWorkOrderStatus::Closed
                    | MasterWorkOrderStatus::Cancelled
            )
        });
        if ops_replay.is_order_cancelled(wo_id_key)
            || !wo.status.is_open_for_scheduling()
            || master_closed
        {
            continue;
        }
        let last_ev = wo_last_event_at.get(&wo_id_key.0).copied();
        let master_is_newer = master_stored
            .zip(last_ev)
            .is_some_and(|(m, ev_ts)| m.updated_at > ev_ts);

        let ops_open = ops_replay.remaining_good_qty_to_deliver(wo_id_key);
        let open_qty = match master_stored {
            Some(m) => {
                let m_open = (m.data.qty_ordered - m.data.qty_completed - m.data.qty_scrapped
                    + m.data.qty_remake)
                    .max(Decimal::ZERO);
                if master_is_newer {
                    m_open
                } else {
                    ops_open.min(m_open)
                }
            }
            None => ops_open,
        };
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let planned_start = if master_is_newer {
            master_stored
                .map(|m| m.data.start_date)
                .unwrap_or(wo.planned_start)
        } else {
            wo.planned_start
        };
        let planned_due = if master_is_newer {
            master_stored
                .map(|m| m.data.due_date)
                .unwrap_or(wo.planned_due)
        } else {
            wo.planned_due
        };

        let wo_segment = if let Some(ref wbs) = wo
            .wbs_id
            .as_ref()
            .or_else(|| master_stored.and_then(|m| m.data.wbs_id.as_ref()))
        {
            PlanningSegment::ProjectWbs(wbs.as_str().to_string())
        } else if let Some(ref so_id) = master_stored.and_then(|m| m.data.sales_order_id.as_ref()) {
            let is_mto = items_by_id
                .get(&wo.part_id)
                .and_then(|it| it.plant_mrp.get(wo.plant.as_str()))
                .is_some_and(|s| matches!(s.planning_strategy, MasterPlanningStrategy::MakeToOrder20));
            if is_mto {
                PlanningSegment::SalesOrderMto((*so_id).clone())
            } else {
                PlanningSegment::PlantUnrestricted
            }
        } else {
            PlanningSegment::PlantUnrestricted
        };

        if !wo_segment.is_unrestricted() {
            mrp_v2
                .receipt_segments
                .insert(wo.id.0.clone(), wo_segment.clone());
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.0.clone(),
            part_id: wo.part_id.clone(),
            plant: wo.plant.clone(),
            source: SupplySource::WorkOrder,
            due_date: planned_due,
            qty: open_qty,
        });

        // Open WO component reservations (`RESB`) feed directly into MRP netting & upward pegging!
        // When an open WO carries explicit CO02-edited components in MasterStore, prefer them over
        // creation-time reservations so dependent demand reflects live component overrides.
        let master_components = master_stored
            .map(|m| m.data.components.as_slice())
            .filter(|c| !c.is_empty());
        if let Some(components) = master_components {
            for comp in components {
                let open_res = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
                if open_res > Decimal::ZERO {
                    mrp_v2.wo_reservations.push(DependentReservation {
                        reservation_id: format!("RES-{}-{}", wo.id.0, comp.part_id.0),
                        work_order_id: wo.id.0.clone(),
                        part_id: comp.part_id.clone(),
                        plant: wo.plant.clone(),
                        segment: wo_segment.clone(),
                        required_date: planned_start,
                        open_qty: open_res,
                    });
                }
            }
        } else {
            for res in &wo.reservations {
                let open_res = res.remaining_qty();
                if open_res > Decimal::ZERO {
                    mrp_v2.wo_reservations.push(DependentReservation {
                        reservation_id: format!("RES-{}-{}", wo.id.0, res.part_id.0),
                        work_order_id: wo.id.0.clone(),
                        part_id: res.part_id.clone(),
                        plant: wo.plant.clone(),
                        segment: wo_segment.clone(),
                        required_date: planned_start,
                        open_qty: open_res,
                    });
                }
            }
        }

        let mut aps_wo = wo.clone();
        if let Some(m) = master_stored
            && m.data.qty_ordered > Decimal::ZERO
        {
            aps_wo.planned_qty.value = m.data.qty_ordered + m.data.qty_remake;
            aps_wo.completed_qty = aps_wo.completed_qty.max(m.data.qty_completed);
            aps_wo.scrapped_qty = aps_wo.scrapped_qty.max(m.data.qty_scrapped);
        }
        aps_wo.planned_start = planned_start;
        aps_wo.planned_due = planned_due;
        open_work_orders.push(aps_wo);
    }

    for stored_wo in &master_wos_stored {
        let wo = &stored_wo.data;
        if seen_wo_ids.contains(&wo.id) {
            continue;
        }
        if !matches!(
            wo.status,
            MasterWorkOrderStatus::Planned
                | MasterWorkOrderStatus::Released
                | MasterWorkOrderStatus::InProgress
        ) {
            continue;
        }
        let open_qty =
            (wo.qty_ordered - wo.qty_completed - wo.qty_scrapped + wo.qty_remake).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let wo_segment = if let Some(ref wbs) = wo.wbs_id {
            PlanningSegment::ProjectWbs(wbs.as_str().to_string())
        } else if let Some(ref so_id) = wo.sales_order_id {
            let is_mto = items_by_id
                .get(&wo.item_id)
                .and_then(|it| it.plant_mrp.get(wo.plant_id.as_str()))
                .is_some_and(|s| matches!(s.planning_strategy, MasterPlanningStrategy::MakeToOrder20));
            if is_mto {
                PlanningSegment::SalesOrderMto(so_id.clone())
            } else {
                PlanningSegment::PlantUnrestricted
            }
        } else {
            PlanningSegment::PlantUnrestricted
        };
        if !wo_segment.is_unrestricted() {
            mrp_v2
                .receipt_segments
                .insert(wo.id.clone(), wo_segment.clone());
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.clone(),
            part_id: wo.item_id.clone(),
            plant: wo.plant_id.clone(),
            source: SupplySource::WorkOrder,
            due_date: wo.due_date,
            qty: open_qty,
        });
        for comp in &wo.components {
            let open_res = (comp.qty_required - comp.qty_issued).max(Decimal::ZERO);
            if open_res > Decimal::ZERO {
                mrp_v2.wo_reservations.push(DependentReservation {
                    reservation_id: format!("RES-{}-{}", wo.id, comp.part_id.0),
                    work_order_id: wo.id.clone(),
                    part_id: comp.part_id.clone(),
                    plant: wo.plant_id.clone(),
                    segment: wo_segment.clone(),
                    required_date: wo.start_date,
                    open_qty: open_res,
                });
            }
        }
        let unit = items_by_id
            .get(&wo.item_id)
            .map(|i| i.base_unit)
            .unwrap_or(Unit::Ea);
        let std_cost = items_by_id
            .get(&wo.item_id)
            .map(|i| i.standard_unit_cost_6dp)
            .unwrap_or(Decimal::ZERO);
        open_work_orders.push(WorkOrder {
            id: WorkOrderId::new(&wo.id),
            company: wo.company.clone(),
            plant: wo.plant_id.clone(),
            part_id: wo.item_id.clone(),
            revision: wo.revision.clone(),
            planned_qty: Qty::new(wo.qty_ordered + wo.qty_remake, unit),
            completed_qty: wo.qty_completed,
            scrapped_qty: wo.qty_scrapped,
            status: match wo.status {
                MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
                MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
                MasterWorkOrderStatus::InProgress => WorkOrderStatus::InProgress,
                _ => WorkOrderStatus::Released,
            },
            routing_id: RoutingId::new(
                wo.routing_id
                    .clone()
                    .unwrap_or_else(|| format!("RT-{}", wo.item_id.as_str())),
            ),
            wbs_id: wo.wbs_id.clone(),
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: std_cost,
            planned_start: wo.start_date,
            planned_due: wo.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: wo.cad_commit.clone(),
            reservations: Vec::new(),
            confirmations: Vec::new(),
            wip_material_cost: wo.actual_material_cost,
            wip_labor_cost: wo.actual_labor_cost,
            wip_machine_cost: wo.actual_overhead_cost,
            wip_scrapped_cost: wo.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        });
    }

    // 8. Live open Sales Orders (`EventStore so.*` + `MasterStore SalesOrderRecord`, deduplicated).
    let mut seen_so_ids: BTreeSet<String> = BTreeSet::new();
    let so_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("so".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    let so_agg_ids: BTreeSet<String> = so_events.into_iter().map(|e| e.aggregate_id).collect();
    for so_id in so_agg_ids {
        if let Ok(so) = SalesOrder::replay_from_store_for_company(store, company, &so_id) {
            seen_so_ids.insert(so.id.clone());
            if matches!(
                so.status,
                CoreSalesOrderStatus::Created
                    | CoreSalesOrderStatus::Allocated
                    | CoreSalesOrderStatus::PartiallyShipped
            ) {
                for line in &so.lines {
                    let open_qty = line.open_to_ship();
                    if open_qty <= Decimal::ZERO {
                        continue;
                    }
                    let dem_id = format!("{}-L{}", so.id, line.line_no);
                    if registered_part_plants.insert((line.part_id.clone(), so.plant.clone())) {
                        if let Some(it) = items_by_id.get(&line.part_id) {
                            let settings = it
                                .plant_mrp
                                .get(so.plant.as_str())
                                .cloned()
                                .unwrap_or_default();
                            let has_bom = bom_parents_by_plant
                                .contains(&(line.part_id.clone(), so.plant.clone()));
                            mrp_v2
                                .parts
                                .push(build_mrp_part_v2(it, &so.plant, &settings, has_bom));
                        } else {
                            mrp_v2.parts.push(MrpPartV2::new(
                                line.part_id.clone(),
                                so.plant.clone(),
                                MakeOrBuyV2::Make,
                                5,
                                Decimal::ZERO,
                            ));
                        }
                    }
                    mrp_v2.independent_demands.push(IndependentDemand {
                        id: dem_id,
                        part_id: line.part_id.clone(),
                        plant: so.plant.clone(),
                        source: match &line.wbs_id {
                            Some(wbs) => DemandSource::Wbs(wbs.clone()),
                            None => DemandSource::SalesOrder,
                        },
                        due_date: line.promised_date.unwrap_or(so.requested_delivery_date),
                        qty: open_qty,
                    });
                }
            }
        }
    }
    for so in &master_sos {
        if seen_so_ids.contains(&so.id) {
            continue;
        }
        if matches!(
            so.status,
            SalesOrderStatus::Cancelled
                | SalesOrderStatus::Closed
                | SalesOrderStatus::Shipped
                | SalesOrderStatus::Invoiced
        ) {
            continue;
        }
        for line in &so.lines {
            let open_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let dem_id = format!("{}-L{}", so.id, line.line_no);
            if registered_part_plants.insert((line.item_id.clone(), so.plant_id.clone())) {
                if let Some(it) = items_by_id.get(&line.item_id) {
                    let settings = it
                        .plant_mrp
                        .get(so.plant_id.as_str())
                        .cloned()
                        .unwrap_or_default();
                    let has_bom = bom_parents_by_plant
                        .contains(&(line.item_id.clone(), so.plant_id.clone()));
                    mrp_v2
                        .parts
                        .push(build_mrp_part_v2(it, &so.plant_id, &settings, has_bom));
                } else {
                    mrp_v2.parts.push(MrpPartV2::new(
                        line.item_id.clone(),
                        so.plant_id.clone(),
                        MakeOrBuyV2::Make,
                        5,
                        Decimal::ZERO,
                    ));
                }
            }
            mrp_v2.independent_demands.push(IndependentDemand {
                id: dem_id,
                part_id: line.item_id.clone(),
                plant: so.plant_id.clone(),
                source: match &line.wbs_id {
                    Some(wbs) => DemandSource::Wbs(wbs.clone()),
                    None => DemandSource::SalesOrder,
                },
                due_date: line
                    .requested_date
                    .or(so.requested_date)
                    .unwrap_or(so.order_date),
                qty: open_qty,
            });
        }
    }

    // 9. Forecast PIRs (`mrp_pirs`), Source Lists (`mrp_source_lists`), and Quota Arrangements
    //    (`mrp_quota_arrangements`).
    let pir_rows = db
        .list_mrp_pirs(company, None, None)
        .map_err(map_erp_err_v2)?;
    for pir in pir_rows {
        if !pir.active {
            continue;
        }
        let qty = pir
            .qty_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let consumed = pir
            .consumed_qty_str
            .trim()
            .parse::<Decimal>()
            .unwrap_or(Decimal::ZERO);
        let open_qty = (qty - consumed).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let Some(period_date) = parse_iso_date(Some(&pir.period_date)) else {
            continue;
        };
        let part_id = PartId::new(&pir.part_id);
        let plant_id = PlantId::new(&pir.plant);
        // Apply Strategy 40 backward/forward consumption windows (`VINT1`/`VINT2`) onto the part.
        let mode = pir.consumption_mode.trim().to_ascii_lowercase();
        let (bwd, fwd) = match mode.as_str() {
            "1" | "backward" | "backward_only" => (i64::from(pir.bwd_days), 0),
            "3" | "forward" | "forward_only" => (0, i64::from(pir.fwd_days)),
            "0" | "none" => (0, 0),
            _ => (i64::from(pir.bwd_days), i64::from(pir.fwd_days)),
        };
        for p in &mut mrp_v2.parts {
            if p.part_id == part_id
                && p.plant == plant_id
                && matches!(
                    p.planning_strategy,
                    PlanningStrategy::PlanningWithFinalAssembly40 { .. }
                )
            {
                p.planning_strategy = PlanningStrategy::PlanningWithFinalAssembly40 {
                    backward_days: bwd,
                    forward_days: fwd,
                };
            }
        }
        mrp_v2.independent_demands.push(IndependentDemand {
            id: pir.pir_id,
            part_id,
            plant: plant_id,
            source: DemandSource::Forecast,
            due_date: period_date,
            qty: open_qty,
        });
    }

    let source_list_rows = db
        .list_mrp_source_lists(company, None, None)
        .map_err(map_erp_err_v2)?;
    for sl in source_list_rows {
        mrp_v2.source_list.push(SourceListEntry {
            part_id: PartId::new(&sl.part_id),
            plant: PlantId::new(&sl.plant),
            vendor_id: sl.vendor_id,
            valid_from: parse_iso_date(Some(&sl.valid_from)),
            valid_to: parse_iso_date(Some(&sl.valid_to)),
            is_fixed: sl.fixed_vendor,
            is_blocked: sl.blocked,
            mrp_relevant: Some("1".to_string()),
            block_reason: None,
        });
    }

    let quota_rows = db
        .list_mrp_quota_arrangements(company, None, None)
        .map_err(map_erp_err_v2)?;
    for qr in quota_rows {
        let items = parse_quota_items_from_payload(&qr.payload_json);
        if !items.is_empty() {
            mrp_v2.quota_arrangements.push(QuotaArrangement {
                quota_number: qr.id,
                part_id: PartId::new(&qr.part_id),
                plant: PlantId::new(&qr.plant),
                valid_from: parse_iso_date(Some(&qr.valid_from)),
                valid_to: parse_iso_date(Some(&qr.valid_to)),
                items,
            });
        }
    }

    // 10. Firmed Planned Orders from MasterStore.
    for plo in &master_plos {
        if plo.firmed && matches!(plo.status, PlannedOrderStatus::Firmed) {
            let kind = match plo.kind {
                MasterPlannedOrderKind::Make => PlannedOrderKind::Make,
                MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
                    PlannedOrderKind::Buy
                }
                MasterPlannedOrderKind::Transfer => PlannedOrderKind::Transfer {
                    source_plant: plo
                        .source_plant
                        .clone()
                        .unwrap_or_else(|| default_plant.clone()),
                },
            };
            let est_unit = items_by_id
                .get(&plo.part_id)
                .map(|i| i.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            mrp_v2.firmed_planned_orders.push(PlannedOrder {
                id: plo.id.clone(),
                part_id: plo.part_id.clone(),
                plant: plo.plant_id.clone(),
                kind,
                llc: 0,
                start_date: plo.start_date,
                due_date: plo.due_date,
                qty: plo.qty,
                estimated_cost: (plo.qty * est_unit).round_dp(2),
            });
            mrp_v2
                .firmed_order_segments
                .insert(plo.id.clone(), parse_planning_segment(plo.segment.as_deref()));
        }
    }

    // 11. Build WorkCenter effective capacity map + Multi-Plant APS Config (`WorkCenterExtensions`
    //     + multi-plant `plant_routings` + live `open_work_orders` + indexed `proj_pm_outages`).
    let mut wc_effective_caps: BTreeMap<String, u32> = BTreeMap::new();
    let mut ops_wcs: Vec<WorkCenter> = Vec::with_capacity(master_wcs.len());
    let mut wc_ext_map: BTreeMap<String, WorkCenterExtensions> = BTreeMap::new();
    let mut known_wc_ids: BTreeSet<String> = BTreeSet::new();

    for wc in &master_wcs {
        let cal = mrp_v2
            .plant_calendars
            .get(&wc.plant_id)
            .cloned()
            .unwrap_or_else(|| default_calendar.clone());
        let (ops_wc, ext) = master_wc_to_ops(wc, currency, cal);
        let eff_cap = ext.effective_daily_capacity_minutes(ops_wc.daily_capacity_minutes);
        wc_effective_caps.insert(wc.id.clone(), eff_cap);
        known_wc_ids.insert(wc.id.clone());
        wc_ext_map.insert(wc.id.clone(), ext);
        ops_wcs.push(ops_wc);
    }

    let pm_outages = parse_pm_outages_targeted(
        db,
        company,
        planning_date,
        store_override,
        &wc_effective_caps,
    )?;

    let aps_config = if !ops_wcs.is_empty() || !master_routings.is_empty() {
        // Ensure any work center referenced by a routing exists in `ops_wcs` so partial master data
        // never aborts finite scheduling.
        for rt in &master_routings {
            for op in &rt.ops {
                if known_wc_ids.insert(op.work_center_id.clone()) {
                    let cal = mrp_v2
                        .plant_calendars
                        .get(&rt.plant_id)
                        .cloned()
                        .unwrap_or_else(|| default_calendar.clone());
                    ops_wcs.push(WorkCenter {
                        id: WorkCenterId::new(&op.work_center_id),
                        plant: rt.plant_id.clone(),
                        name: op.work_center_id.clone(),
                        kind: WorkCenterKind::Cnc,
                        daily_capacity_minutes: 480,
                        labor_rate_per_hr: Decimal::from(65),
                        machine_rate_per_hr: Decimal::from(45),
                        currency,
                        cost_center: None,
                        calendar: cal,
                    });
                }
            }
        }

        let mut legacy_routings: BTreeMap<PartId, Routing> = BTreeMap::new();
        let mut cfg = ApsConfig::new(ops_wcs, BTreeMap::new(), open_work_orders)
            .with_pm_outages(pm_outages.clone());
        for (wc_id, ext) in wc_ext_map {
            cfg.set_wc_extensions(wc_id, ext);
        }
        for (wo_id, (priority, is_rush)) in &wo_priority_by_id {
            cfg.set_order_priority(
                wo_id.clone(),
                ApsConfig::priority_rank_from_label(priority, *is_rush),
            );
        }
        for rt in &master_routings {
            if rt.ops.is_empty() {
                continue;
            }
            let ops_rt = master_routing_to_ops(rt);
            legacy_routings
                .entry(rt.item_id.clone())
                .or_insert_with(|| ops_rt.clone());
            cfg.add_plant_routing(rt.plant_id.clone(), rt.item_id.clone(), ops_rt);
        }
        cfg.routings = legacy_routings;
        Some(cfg)
    } else {
        None
    };

    // 12. Per-order CM25 work-center dispatch overrides (`aps.work_center_override`).
    let mut cm25_wc_overrides: BTreeMap<(String, u32), WorkCenterId> = BTreeMap::new();
    let cm25_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("cm25".to_string()),
            ..Default::default()
        })
        .map_err(map_erp_err_v2)?;
    for ev in cm25_events {
        if matches!(
            ev.event_type.as_str(),
            "aps.work_center_override" | "cm25.operation_dispatched"
        ) && let Some(order_id) = ev.payload.get("order_id").and_then(Value::as_str)
            && let Some(wc_id) = ev.payload.get("work_center_id").and_then(Value::as_str)
            && let Some(op_seq) = ev.payload.get("op_seq").and_then(Value::as_u64)
        {
            let order_trimmed = order_id.trim();
            let wc_trimmed = wc_id.trim();
            if !order_trimmed.is_empty() && !wc_trimmed.is_empty() {
                cm25_wc_overrides.insert(
                    (order_trimmed.to_string(), op_seq as u32),
                    WorkCenterId::new(wc_trimmed),
                );
            }
        }
    }

    Ok(HydratedTenantMrp {
        company: company.clone(),
        default_plant,
        currency,
        mrp_v2,
        aps_config,
        pm_outages,
        excluded_q_stock_count,
        items_by_id,
        master_pos,
        master_sos,
        master_wcs,
        master_routings,
        active_boms,
        plants,
        wo_priority_by_id,
        cm25_wc_overrides,
    })
}

fn parse_planning_date(raw: Option<&str>) -> Result<NaiveDate, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(Utc::now().date_naive()),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| {
            ApiV2Err::validation(format!(
                "invalid planning_date '{s}'; expected YYYY-MM-DD"
            ))
        }),
    }
}

fn parse_required_date(raw: &str, field: &str) -> Result<NaiveDate, ApiV2Err> {
    NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").map_err(|_| {
        ApiV2Err::validation(format!("invalid {field} '{raw}'; expected YYYY-MM-DD"))
    })
}

fn parse_opt_date(raw: Option<&str>, field: &str) -> Result<Option<NaiveDate>, ApiV2Err> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => parse_required_date(s, field).map(Some),
    }
}

fn parse_decimal_input(raw: &Value, field: &str) -> Result<Decimal, ApiV2Err> {
    match raw {
        Value::String(s) => s
            .trim()
            .parse::<Decimal>()
            .map_err(|_| ApiV2Err::validation(format!("invalid decimal '{s}' for '{field}'"))),
        Value::Number(n) => n
            .to_string()
            .parse::<Decimal>()
            .map_err(|_| ApiV2Err::validation(format!("invalid number '{n}' for '{field}'"))),
        _ => Err(ApiV2Err::validation(format!(
            "invalid numeric value for '{field}'"
        ))),
    }
}

// ============================================================================
// Query / Request DTOs
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct Md04Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Md07Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub controller: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RunMrpRequest {
    #[serde(default = "default_mrp_mode")]
    pub mode: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

fn default_mrp_mode() -> String {
    "regenerative".to_string()
}

#[derive(Debug, Default, Deserialize)]
pub struct PeggingQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TriageQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SaveTriageRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub exception_key: String,
    pub status: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ExecuteExceptionRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub exception_code: Option<String>,
    pub reference_id: String,
    pub action: String,
    #[serde(default)]
    pub target_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default, alias = "plant_id")]
    pub plant: Option<String>,
    #[serde(default, alias = "qty")]
    pub quantity: Option<Value>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Cm25Query {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DispatchCm25Request {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub planned_order_id: Option<String>,
    pub work_center_id: String,
    #[serde(default)]
    pub op_seq: Option<u32>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct WhatIfRequest {
    #[serde(default = "default_scenario_name")]
    pub scenario_name: String,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub deltas: Vec<WhatIfDelta>,
    #[serde(default)]
    pub include_aps: bool,
}

fn default_scenario_name() -> String {
    "what-if".to_string()
}

#[derive(Debug, Default, Deserialize)]
pub struct ConvertPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    /// Target document type: `"pr"`, `"po"`, `"wo"`, or `"sto"`.
    /// Defaults to `"wo"` for `Make`, `"sto"` for `Transfer`, and `"pr"` for `Buy`.
    #[serde(default, alias = "target_kind")]
    pub target: Option<String>,
    #[serde(default)]
    pub is_subcontract: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, alias = "issue")]
    pub issue_immediately: Option<bool>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub source_plant: Option<String>,
    #[serde(default)]
    pub buyer: Option<String>,
    #[serde(default)]
    pub routing_id: Option<String>,
    /// Optional explicit planned order fields when converting a freshly computed or ad-hoc order.
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub qty: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FirmPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub qty: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct SplitPlannedOrderRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    pub split_qty: Value,
    #[serde(default)]
    pub second_due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchConvertItem {
    pub planned_order_id: String,
    #[serde(default, alias = "target_kind")]
    pub target: Option<String>,
    #[serde(default)]
    pub is_subcontract: Option<bool>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, alias = "issue")]
    pub issue_immediately: Option<bool>,
    #[serde(default)]
    pub vendor_id: Option<String>,
    #[serde(default)]
    pub source_plant: Option<String>,
    #[serde(default)]
    pub buyer: Option<String>,
    #[serde(default)]
    pub routing_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BatchConvertPlannedOrdersRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub planning_date: Option<String>,
    pub conversions: Vec<BatchConvertItem>,
}

// ============================================================================
// Route Handlers — MD04, MD07, Run, Pegging, Triage, Execute, CM25, What-If
// ============================================================================

fn compute_md04_shortage(list: &Md04List) -> Decimal {
    let min_raw_avail = list
        .rows
        .iter()
        .map(|r| r.available_qty)
        .min()
        .unwrap_or(Decimal::ZERO);
    let mut running_firm = Decimal::ZERO;
    let mut min_firm_avail: Option<Decimal> = None;
    for row in &list.rows {
        if !matches!(row.kind, Md04ElementKind::PlannedOrder(_)) {
            running_firm += row.change_qty;
            min_firm_avail = Some(match min_firm_avail {
                Some(prev) => prev.min(running_firm),
                None => running_firm,
            });
        }
    }
    let firm_min = min_firm_avail.unwrap_or(Decimal::ZERO);
    let min_projected = min_raw_avail.min(firm_min);
    let target_floor = list.safety_stock.max(Decimal::ZERO);
    (target_floor - min_projected).max(Decimal::ZERO)
}

/// `GET /api/v2/tenants/{tenant}/mrp/md04?plant=&company=&part_id=&limit=&offset=`
pub async fn get_mrp_md04(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<Md04Query>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        query.plant.as_deref(),
        planning_date,
        None,
    )?;

    let mut output: MrpOutput = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
    let requested_plant_id = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref plant_id) = requested_plant_id {
        if !principal.actor.can_access_scope(&company, Some(plant_id)) {
            return Err(ApiV2Err::forbidden(format!(
                "plant '{}' is outside caller scope",
                plant_id.as_str()
            )));
        }
        output = filter_mrp_output_by_plant(&output, plant_id);
    } else {
        output.exceptions.retain(|exc| {
            exc.plant
                .as_ref()
                .is_none_or(|pl| principal.actor.can_access_scope(&company, Some(pl)))
        });
    }

    let requested_part_id = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new);
    if let Some(ref target_part) = requested_part_id {
        output.md04.retain(|p, _| p == target_part);
        output.md04_by_key.retain(|k, _| &k.part_id == target_part);
        output.planned_orders.retain(|o| &o.part_id == target_part);
        output.exceptions.retain(|e| &e.part_id == target_part);
        output.pegging_links.retain(|l| &l.part_id == target_part);
        output
            .supply_pegging_links
            .retain(|l| &l.part_id == target_part);
    }

    let total_parts = output.md04.len();
    if query.offset.is_some() || query.limit.is_some() {
        let offset = query.offset.unwrap_or(0);
        let limit = query.limit.unwrap_or(usize::MAX);
        let kept_parts: BTreeSet<PartId> = output
            .md04
            .keys()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();
        output.md04.retain(|p, _| kept_parts.contains(p));
        output
            .md04_by_key
            .retain(|k, _| kept_parts.contains(&k.part_id));
    }

    // Build live cross-plant stock & inbound STO transfer visibility for sibling plants.
    let ledger = StockLedger::project(db.as_ref(), &company).map_err(map_erp_err_v2)?;
    let sto_rows = db.list_stos(&company, None, None).map_err(map_erp_err_v2)?;

    let mut plant_names: BTreeMap<PlantId, String> = BTreeMap::new();
    for pl in &hydrated.plants {
        if principal.actor.can_access_scope(&company, Some(&pl.plant_id)) {
            plant_names.insert(pl.plant_id.clone(), pl.name.clone());
        }
    }

    #[derive(Default, Clone)]
    struct SiblingStockAgg {
        unrestricted: Decimal,
        reserved: Decimal,
        quarantined: Decimal,
        ledger_in_transit_in: Decimal,
        sto_in_transit_in: Decimal,
    }
    let mut stock_by_part_plant: BTreeMap<(PartId, PlantId), SiblingStockAgg> = BTreeMap::new();
    for pos in ledger.positions() {
        if !principal
            .actor
            .can_access_scope(&pos.key.company, Some(&pos.key.plant))
        {
            continue;
        }
        plant_names
            .entry(pos.key.plant.clone())
            .or_insert_with(|| pos.key.plant.as_str().to_string());
        let agg = stock_by_part_plant
            .entry((pos.key.part_id.clone(), pos.key.plant.clone()))
            .or_default();
        match &pos.key.bucket {
            StockBucket::Unrestricted => {
                agg.unrestricted += pos.on_hand;
                agg.reserved += pos.reserved;
            }
            StockBucket::Quarantine => {
                agg.quarantined += pos.on_hand;
            }
            StockBucket::InTransit => {
                agg.ledger_in_transit_in += pos.on_hand;
            }
            _ => {}
        }
    }

    let mut firm_demand_by_part_plant: BTreeMap<(PartId, PlantId), Decimal> = BTreeMap::new();
    for dem in &hydrated.mrp_v2.independent_demands {
        if dem.qty > Decimal::ZERO {
            *firm_demand_by_part_plant
                .entry((dem.part_id.clone(), dem.plant.clone()))
                .or_insert(Decimal::ZERO) += dem.qty;
        }
    }
    for res in &hydrated.mrp_v2.wo_reservations {
        if res.open_qty > Decimal::ZERO {
            *firm_demand_by_part_plant
                .entry((res.part_id.clone(), res.plant.clone()))
                .or_insert(Decimal::ZERO) += res.open_qty;
        }
    }

    let target_parts: Vec<PartId> = if let Some(ref tp) = requested_part_id {
        vec![tp.clone()]
    } else {
        output.md04.keys().cloned().collect()
    };
    let target_part_set: BTreeSet<PartId> = target_parts.iter().cloned().collect();

    let mut active_inbound_transfers = Vec::new();
    for sto in &sto_rows {
        let st_lower = sto.status.trim().to_ascii_lowercase();
        if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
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
        let part_id = PartId::new(&sto.part_id);
        let recv_plant = PlantId::new(&sto.receiving_plant);
        let sup_plant = PlantId::new(&sto.supplying_plant);
        if principal.actor.can_access_scope(&company, Some(&recv_plant)) {
            plant_names
                .entry(recv_plant.clone())
                .or_insert_with(|| sto.receiving_plant.clone());
            stock_by_part_plant
                .entry((part_id.clone(), recv_plant.clone()))
                .or_default()
                .sto_in_transit_in += effective_in_transit;
        }
        if principal.actor.can_access_scope(&company, Some(&sup_plant)) {
            plant_names
                .entry(sup_plant.clone())
                .or_insert_with(|| sto.supplying_plant.clone());
        }

        let part_matches = target_part_set.is_empty() || target_part_set.contains(&part_id);
        let plant_matches = match &requested_plant_id {
            Some(rp) => &recv_plant == rp,
            None => principal.actor.can_access_scope(&company, Some(&recv_plant)),
        };
        if part_matches && plant_matches {
            let extra: Value =
                serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
            active_inbound_transfers.push(json!({
                "sto_id": sto.sto_id,
                "transfer_id": sto.sto_id,
                "part_id": sto.part_id,
                "supplying_plant": sto.supplying_plant,
                "from_plant_id": sto.supplying_plant,
                "receiving_plant": sto.receiving_plant,
                "to_plant_id": sto.receiving_plant,
                "qty_ordered": qty_ordered.normalize().to_string(),
                "qty_in_transit": effective_in_transit.normalize().to_string(),
                "qty_received": qty_received.normalize().to_string(),
                "open_qty": open_qty.normalize().to_string(),
                "due_date": sto.due_date,
                "status": sto.status,
                "priority": extra.get("priority").and_then(|v| v.as_str()).unwrap_or("normal"),
                "dest_storage_location": extra.get("dest_storage_location").and_then(|v| v.as_str()),
                "notes": extra.get("notes").and_then(|v| v.as_str()),
            }));
        }
    }

    let mut other_plants_availability = Vec::new();
    let mut other_plants_availability_by_part: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for part_id in &target_parts {
        let active_plant = requested_plant_id
            .clone()
            .or_else(|| output.md04.get(part_id).map(|l| l.plant.clone()))
            .unwrap_or_else(|| hydrated.default_plant.clone());

        let mut active_shortage = Decimal::ZERO;
        let mut matched_key = false;
        for (k, list) in &output.md04_by_key {
            if &k.part_id == part_id && k.plant_id == active_plant {
                matched_key = true;
                active_shortage = active_shortage.max(compute_md04_shortage(list));
            }
        }
        if !matched_key
            && let Some(list) = output.md04.get(part_id)
            && list.plant == active_plant
        {
            active_shortage = compute_md04_shortage(list);
        }

        let mut part_rows = Vec::new();
        for (sib_plant, sib_name) in &plant_names {
            if sib_plant == &active_plant {
                continue;
            }
            let agg = stock_by_part_plant
                .get(&(part_id.clone(), sib_plant.clone()))
                .cloned()
                .unwrap_or_default();
            let in_transit_in = agg.ledger_in_transit_in.max(agg.sto_in_transit_in);
            let available_shelf = (agg.unrestricted - agg.reserved).max(Decimal::ZERO);
            let sib_demand = firm_demand_by_part_plant
                .get(&(part_id.clone(), sib_plant.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            let net_available = (available_shelf - sib_demand).max(Decimal::ZERO);
            let can_cover_shortage =
                active_shortage > Decimal::ZERO && net_available >= active_shortage;
            let recommended_expedite_qty = if active_shortage > Decimal::ZERO {
                active_shortage.min(net_available)
            } else {
                Decimal::ZERO
            };

            let row = json!({
                "part_id": part_id.as_str(),
                "plant_id": sib_plant.as_str(),
                "plant_name": sib_name,
                "unrestricted_qty": agg.unrestricted.normalize().to_string(),
                "quarantined_qty": agg.quarantined.normalize().to_string(),
                "reserved_qty": agg.reserved.normalize().to_string(),
                "in_transit_in_qty": in_transit_in.normalize().to_string(),
                "net_available_qty": net_available.normalize().to_string(),
                "active_plant_id": active_plant.as_str(),
                "active_plant_shortage_qty": active_shortage.normalize().to_string(),
                "can_cover_shortage": can_cover_shortage,
                "recommended_expedite_qty": recommended_expedite_qty.normalize().to_string(),
            });
            part_rows.push(row.clone());
            other_plants_availability.push(row);
        }
        other_plants_availability_by_part.insert(part_id.as_str().to_string(), part_rows);
    }

    ok_v2(json!({
        "company": hydrated.company.as_str(),
        "plant_filter": query.plant,
        "part_filter": query.part_id,
        "total_parts": total_parts,
        "planning_date": planning_date,
        "pm_outages": hydrated.pm_outages,
        "excluded_q_stock_pools": hydrated.excluded_q_stock_count,
        "mrp": output,
        "other_plants_availability": other_plants_availability,
        "other_plants_availability_by_part": other_plants_availability_by_part,
        "active_inbound_transfers": active_inbound_transfers,
    }))
}

/// `GET /api/v2/tenants/{tenant}/mrp/md04/{part_id}?plant=&company=&planning_date=`
pub async fn get_mrp_md04_for_part(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, part_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(mut query): Query<Md04Query>,
) -> ApiV2Result {
    query.part_id = Some(part_id);
    get_mrp_md04(State(state), AxumPath(tenant), headers, Query(query)).await
}

/// `GET /api/v2/tenants/{tenant}/mrp/md07?controller=&plant=&company=&part_id=&limit=&offset=`
pub async fn get_mrp_md07(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<Md07Query>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(pl) = plant_filter {
        let pid = PlantId::new(pl);
        if !principal.actor.can_access_scope(&company, Some(&pid)) {
            return Err(ApiV2Err::forbidden(format!(
                "plant '{pl}' is outside caller scope"
            )));
        }
    }

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(&db, &company, plant_filter, planning_date, None)?;
    let output = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
    let controller_filter = query
        .controller
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut cockpit = build_md07_cockpit(&output, controller_filter, plant_filter);

    if let Some(part_str) = query
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let target_part = PartId::new(part_str);
        cockpit.rows.retain(|r| r.part_id == target_part);
    }
    let total_rows = cockpit.rows.len();
    if query.offset.is_some() || query.limit.is_some() {
        let offset = query.offset.unwrap_or(0);
        let limit = query.limit.unwrap_or(usize::MAX);
        cockpit.rows = cockpit
            .rows
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
    }
    let triage = db
        .list_mrp_exception_triage(&company)
        .map_err(map_erp_err_v2)?;

    ok_v2(json!({
        "company": hydrated.company.as_str(),
        "total_rows": total_rows,
        "pm_outages": hydrated.pm_outages,
        "triage": triage,
        "cockpit": cockpit,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/run`
///
/// Runs live multi-plant MRP II (`mode: "regenerative" | "netch"`) and persists freshly planned
/// orders cleanly into `MasterStore` while preserving all `Firmed` and `Converted` planned orders.
pub async fn post_mrp_run(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: RunMrpRequest = if body.is_empty() {
        RunMrpRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let mode_norm = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode_norm.as_str(), "regenerative" | "netch") {
        return Err(ApiV2Err::validation(format!(
            "unsupported MRP run mode '{}'; expected 'regenerative' or 'netch'",
            req.mode
        )));
    }

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let plant_filter = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    enforce_tenant_write(
        &principal,
        &company,
        plant_filter.as_ref(),
        Permission::RunSimulation,
    )?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        plant_filter.as_ref().map(PlantId::as_str),
        planning_date,
        None,
    )?;

    let full_output = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
    let output = match &plant_filter {
        Some(pl) => filter_mrp_output_by_plant(&full_output, pl),
        None => full_output,
    };

    let existing_plos = list_all_master_stored::<PlannedOrderRecord>(&db, &company)?;
    let existing_by_id: BTreeMap<String, &StoredEntity<PlannedOrderRecord>> = existing_plos
        .iter()
        .map(|s| (s.data.id.clone(), s))
        .collect();
    let live_ids: BTreeSet<&str> = output.planned_orders.iter().map(|o| o.id.as_str()).collect();

    let mut persisted_count = 0usize;
    let mut archived_stale_count = 0usize;

    db.with_writer_tx(|tx| {
        for plo in &output.planned_orders {
            if let Some(stored) = existing_by_id.get(&plo.id) {
                // NEVER overwrite Firmed or Converted orders during automated MRP runs.
                if stored.data.firmed
                    || matches!(
                        stored.data.status,
                        PlannedOrderStatus::Firmed | PlannedOrderStatus::Converted
                    )
                {
                    continue;
                }
            }
            let is_subcon = output
                .subcontract_orders
                .iter()
                .any(|s| s.planned_order_id == plo.id);
            let master_kind = match &plo.kind {
                PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                PlannedOrderKind::Buy => {
                    if is_subcon {
                        MasterPlannedOrderKind::Subcontract
                    } else {
                        MasterPlannedOrderKind::Buy
                    }
                }
            };
            let source_plant = match &plo.kind {
                PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                _ => None,
            };
            let segment = output.order_segments.get(&plo.id).map(|s| s.to_string());
            let root_ref = output
                .pegging_for_order(&plo.id)
                .first()
                .map(|l| l.root_demand_id.clone());

            let record = PlannedOrderRecord {
                id: plo.id.clone(),
                company: company.clone(),
                plant_id: plo.plant.clone(),
                part_id: plo.part_id.clone(),
                segment,
                kind: master_kind,
                qty: plo.qty,
                start_date: plo.start_date,
                due_date: plo.due_date,
                firmed: false,
                root_pegging_ref: root_ref,
                source_plant,
                status: PlannedOrderStatus::Planned,
                converted_ref: None,
            };

            if let Some(stored) = existing_by_id.get(&plo.id) {
                if mode_norm == "netch" && stored.data == record {
                    continue;
                }
                MasterStore::update(tx, &record, stored.version)?;
                persisted_count += 1;
            } else {
                MasterStore::create(tx, &record)?;
                persisted_count += 1;
            }
        }

        // In regenerative mode, archive stale non-firmed Planned records that MRP no longer needs.
        if mode_norm == "regenerative" {
            for stored in &existing_plos {
                if stored.data.firmed || stored.data.status != PlannedOrderStatus::Planned {
                    continue;
                }
                if let Some(ref pf) = plant_filter
                    && &stored.data.plant_id != pf
                {
                    continue;
                }
                if !live_ids.contains(stored.data.id.as_str()) {
                    MasterStore::archive(
                        tx,
                        PlannedOrderRecord::KIND,
                        &stored.data.id,
                        stored.version,
                    )?;
                    archived_stale_count += 1;
                }
            }
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let run_id = format!(
        "MRP-{}-{}",
        mode_norm.to_ascii_uppercase(),
        db.next_sequence("MRP-RUN").map_err(map_erp_err_v2)?
    );
    let ev = EventEnvelope::new(
        company.clone(),
        plant_filter.clone(),
        &principal.actor.id,
        "v2-mrp-run",
        "mrp_run",
        &run_id,
        "mrp.run_completed",
        json!({
            "run_id": run_id,
            "mode": mode_norm,
            "planning_date": planning_date.to_string(),
            "planned_orders_count": output.planned_orders.len(),
            "exceptions_count": output.exceptions.len(),
            "persisted_planned_orders": persisted_count,
            "archived_stale_orders": archived_stale_count,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.run_completed",
            "company": company.as_str(),
            "run_id": run_id,
            "mode": mode_norm,
            "planning_date": planning_date,
            "planned_orders_count": output.planned_orders.len(),
            "exceptions_count": output.exceptions.len(),
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "run_id": run_id,
        "mode": mode_norm,
        "company": company.as_str(),
        "plant_filter": plant_filter,
        "planning_date": planning_date,
        "planned_orders_count": output.planned_orders.len(),
        "exceptions_count": output.exceptions.len(),
        "persisted_planned_orders": persisted_count,
        "archived_stale_orders": archived_stale_count,
        "mrp": output,
    }))
}

/// `GET /api/v2/tenants/{tenant}/mrp/pegging/{doc_id}?company=&plant=&planning_date=`
pub async fn get_mrp_pegging(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, doc_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<PeggingQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        query.plant.as_deref(),
        planning_date,
        None,
    )?;
    let output = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;

    let root_demands = trace_supply_to_root_demands(&output, &doc_id);
    let mut chain_doc_ids: BTreeSet<&str> = BTreeSet::new();
    chain_doc_ids.insert(doc_id.as_str());
    for chain in &root_demands {
        for id in &chain.order_chain {
            chain_doc_ids.insert(id.as_str());
        }
    }

    let supply_links: Vec<Value> = output
        .supply_pegging_links
        .iter()
        .filter(|l| {
            chain_doc_ids.contains(l.supply_doc_id.as_str())
                || l.root_demand_id == doc_id
                || l.parent_doc_id.as_deref() == Some(doc_id.as_str())
        })
        .filter_map(|l| serde_json::to_value(l).ok())
        .collect();

    let links: Vec<Value> = if !supply_links.is_empty() {
        supply_links
    } else {
        output
            .pegging_links
            .iter()
            .filter(|l| {
                chain_doc_ids.contains(l.planned_order_id.as_str())
                    || l.root_demand_id == doc_id
                    || l.parent_planned_order_id.as_deref() == Some(doc_id.as_str())
            })
            .filter_map(|l| serde_json::to_value(l).ok())
            .collect()
    };

    ok_v2(json!({
        "doc_id": doc_id,
        "company": company.as_str(),
        "planning_date": planning_date,
        "links": links,
        "root_demands": root_demands,
    }))
}

/// `GET /api/v2/tenants/{tenant}/mrp/exceptions/triage?company=&plant=`
pub async fn get_mrp_exception_triage(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<TriageQuery>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let triage = db
        .list_mrp_exception_triage(&company)
        .map_err(map_erp_err_v2)?;
    ok_v2(json!({
        "company": company.as_str(),
        "triage": triage,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/exceptions/triage`
pub async fn post_mrp_exception_triage(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: SaveTriageRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_write(&principal, &company, None, Permission::WriteDraft)?;

    let key = req.exception_key.trim();
    if key.is_empty() {
        return Err(ApiV2Err::validation("exception_key must not be empty"));
    }
    let status_norm = req.status.trim().to_ascii_lowercase();
    if !matches!(
        status_norm.as_str(),
        "open" | "acknowledged" | "deferred" | "resolved"
    ) {
        return Err(ApiV2Err::validation(format!(
            "invalid triage status '{}'; expected open, acknowledged, deferred, or resolved",
            req.status
        )));
    }

    let row = MrpExceptionTriageRow {
        company: company.clone(),
        exception_key: key.to_string(),
        status: status_norm,
        note: req
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        updated_by: principal.actor.id.clone(),
        updated_at: Utc::now().to_rfc3339(),
    };
    db.upsert_mrp_exception_triage(&row)
        .map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.exception_triaged",
            "company": company.as_str(),
            "exception_key": row.exception_key,
            "status": row.status,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "triage": row }))
}

fn split_po_line_reference(raw: &str) -> (&str, Option<u32>) {
    if let Some((base, suffix)) = raw.rsplit_once("-L")
        && let Ok(line_no) = suffix.parse::<u32>()
    {
        return (base, Some(line_no));
    }
    (raw, None)
}

fn parse_bucket_date(ref_id: &str) -> Option<NaiveDate> {
    let rest = ref_id
        .strip_prefix("BUCKET-")
        .or_else(|| ref_id.strip_prefix("bucket-"))
        .or_else(|| {
            if ref_id.len() >= 7 && ref_id[..7].eq_ignore_ascii_case("BUCKET-") {
                Some(&ref_id[7..])
            } else {
                None
            }
        })?;
    let date_part = rest.get(..10).unwrap_or(rest);
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
}

fn parse_opt_positive_decimal(raw: Option<&Value>, field: &str) -> Result<Option<Decimal>, ApiV2Err> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if let Some(s) = val.as_str()
        && s.trim().is_empty()
    {
        return Ok(None);
    }
    let parsed = parse_decimal_input(val, field)?;
    if parsed <= Decimal::ZERO {
        return Err(ApiV2Err::validation(format!("{field} must be positive")));
    }
    Ok(Some(parsed))
}

fn resolve_item_planned_order_spec(
    hydrated: &HydratedTenantMrp,
    part_id: &PartId,
    plant_id: &PlantId,
) -> (MasterPlannedOrderKind, Option<PlantId>, i64) {
    let item = hydrated.items_by_id.get(part_id);
    let settings = item
        .and_then(|i| i.plant_mrp.get(plant_id.as_str()))
        .cloned()
        .unwrap_or_default();
    let has_bom = hydrated
        .active_boms
        .contains_key(&(part_id.clone(), plant_id.clone()));
    let proc_type = settings
        .procurement_type
        .as_deref()
        .or_else(|| item.and_then(|i| i.procurement_type.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase);

    let (kind, source_plant) = match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => match settings.source_plant.clone() {
            Some(src) if src != *plant_id => (MasterPlannedOrderKind::Transfer, Some(src)),
            _ => (MasterPlannedOrderKind::Buy, None),
        },
        SpecialProcurement::Subcontract30 => (MasterPlannedOrderKind::Subcontract, None),
        SpecialProcurement::Phantom50 => (MasterPlannedOrderKind::Make, None),
        SpecialProcurement::None => match proc_type.as_deref() {
            Some("E") => (MasterPlannedOrderKind::Make, None),
            Some("F") => (MasterPlannedOrderKind::Buy, None),
            Some("X") => {
                if has_bom {
                    (MasterPlannedOrderKind::Make, None)
                } else {
                    (MasterPlannedOrderKind::Buy, None)
                }
            }
            _ => match item.map(|i| i.kind) {
                Some(ItemKind::Manufactured | ItemKind::Phantom) => {
                    (MasterPlannedOrderKind::Make, None)
                }
                _ => {
                    if has_bom {
                        (MasterPlannedOrderKind::Make, None)
                    } else {
                        (MasterPlannedOrderKind::Buy, None)
                    }
                }
            },
        },
    };

    let lead_days = match kind {
        MasterPlannedOrderKind::Make => settings
            .in_house_production_days
            .unwrap_or(settings.lead_time_days),
        MasterPlannedOrderKind::Buy
        | MasterPlannedOrderKind::Subcontract
        | MasterPlannedOrderKind::Transfer => settings
            .planned_delivery_days
            .unwrap_or(settings.lead_time_days),
    };
    (kind, source_plant, i64::from(lead_days).max(0))
}

fn load_live_mrp<'a>(
    cache: &'a mut Option<(HydratedTenantMrp, MrpOutput)>,
    db: &TenantDb,
    company: &CompanyCode,
    planning_date: NaiveDate,
) -> Result<&'a (HydratedTenantMrp, MrpOutput), ApiV2Err> {
    if cache.is_none() {
        let hydrated = hydrate_live_tenant_mrp(db, company, None, planning_date, None)?;
        let out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
        *cache = Some((hydrated, out));
    }
    Ok(cache.as_ref().expect("populated above"))
}

struct ExceptionExecutionOutcome {
    entity_kind: &'static str,
    resolved_id: String,
    event_id: Option<String>,
    updated_doc: Value,
    created_order_id: Option<String>,
    planned_order: Option<Value>,
    work_order: Option<Value>,
    purchase_order: Option<Value>,
    stock_transfer_order: Option<Value>,
}

fn compute_planned_order_reschedule_dates(
    action_norm: &str,
    cur_start: NaiveDate,
    cur_due: NaiveDate,
    planning_date: NaiveDate,
    requested_target: Option<NaiveDate>,
    fallback_lead_days: i64,
    ref_id: &str,
) -> Result<(NaiveDate, NaiveDate), ApiV2Err> {
    let is_past_due = cur_start < planning_date || cur_due < planning_date;
    let advance_past_due = matches!(action_norm, "reschedule" | "expedite") && is_past_due;
    let target = requested_target
        .or_else(|| (action_norm == "expedite" || advance_past_due).then_some(planning_date))
        .ok_or_else(|| {
            ApiV2Err::validation(format!(
                "{action_norm} on planned order '{ref_id}' requires target_date"
            ))
        })?;
    let existing_span = (cur_due - cur_start).num_days().max(0);
    let lead_days = if existing_span > 0 {
        existing_span
    } else {
        fallback_lead_days.max(0)
    };
    let new_start = (target - Duration::days(lead_days)).max(planning_date);
    let new_due = target.max(new_start + Duration::days(lead_days));
    Ok((new_start, new_due))
}

fn lookup_item_lead_time_days(db: &TenantDb, part_id: &PartId, plant_id: &PlantId) -> i64 {
    let Ok(Some(stored)) = db.with_reader(|conn| MasterStore::get::<ItemRecord>(conn, part_id.as_str()))
    else {
        return 0;
    };
    let Some(settings) = stored.data.plant_mrp.get(plant_id.as_str()) else {
        return 0;
    };
    let days = settings
        .in_house_production_days
        .or(settings.planned_delivery_days)
        .unwrap_or(settings.lead_time_days);
    i64::from(days).max(0)
}

#[allow(clippy::too_many_arguments)]
fn convert_planned_order_for_exception(
    db: &TenantDb,
    principal: &bomcad_auth::AuthenticatedPrincipal,
    hydrated: &HydratedTenantMrp,
    live_out: &MrpOutput,
    plo_rec: &PlannedOrderRecord,
    planning_date: NaiveDate,
) -> Result<ExceptionExecutionOutcome, ApiV2Err> {
    let can_make = !principal.is_agent
        && (principal.actor.has_permission(Permission::ReleaseProduction)
            || principal.actor.has_permission(Permission::Admin));
    let can_sto = !principal.is_agent && principal.actor.has_permission(Permission::WriteDraft);

    let (target, status_override) = match plo_rec.kind {
        MasterPlannedOrderKind::Make if can_make => (Some("wo".to_string()), None),
        MasterPlannedOrderKind::Transfer if can_sto && plo_rec.source_plant.is_some() => {
            (Some("sto".to_string()), None)
        }
        MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
            (Some("po".to_string()), Some("draft".to_string()))
        }
        _ => {
            let plo_val = serde_json::to_value(plo_rec).unwrap_or(Value::Null);
            return Ok(ExceptionExecutionOutcome {
                entity_kind: "planned_order",
                resolved_id: plo_rec.id.clone(),
                event_id: None,
                updated_doc: plo_val.clone(),
                created_order_id: Some(plo_rec.id.clone()),
                planned_order: Some(plo_val),
                work_order: None,
                purchase_order: None,
                stock_transfer_order: None,
            });
        }
    };

    let convert_req = ConvertPlannedOrderRequest {
        company: Some(hydrated.company.as_str().to_string()),
        plant: Some(plo_rec.plant_id.as_str().to_string()),
        planning_date: Some(planning_date.to_string()),
        target,
        is_subcontract: Some(matches!(plo_rec.kind, MasterPlannedOrderKind::Subcontract)),
        status: status_override,
        source_plant: plo_rec
            .source_plant
            .as_ref()
            .map(|p| p.as_str().to_string()),
        ..Default::default()
    };
    let outcome = convert_single_planned_order(
        db,
        principal,
        hydrated,
        live_out,
        &plo_rec.id,
        planning_date,
        &convert_req,
    )?;
    let plo_val = serde_json::to_value(&outcome.planned_order).unwrap_or(Value::Null);
    let doc_val = outcome.document.clone();
    let (work_order, purchase_order, stock_transfer_order) = match outcome.converted_kind {
        "work_order" => (Some(doc_val.clone()), None, None),
        "purchase_order" | "subcontract_purchase_order" => (None, Some(doc_val.clone()), None),
        "stock_transfer_order" => (None, None, Some(doc_val.clone())),
        _ => (None, None, None),
    };
    Ok(ExceptionExecutionOutcome {
        entity_kind: outcome.converted_kind,
        resolved_id: outcome.converted_id.clone(),
        event_id: None,
        updated_doc: doc_val,
        created_order_id: Some(outcome.converted_id),
        planned_order: Some(plo_val),
        work_order,
        purchase_order,
        stock_transfer_order,
    })
}

/// `POST /api/v2/tenants/{tenant}/mrp/exceptions/execute`
///
/// One-click SAP `OMDU` exception execution (`create_order` | `expedite` | `defer` |
/// `reschedule` | `cancel`) covering Purchase Orders, Work Orders, persisted or live
/// ephemeral Planned Orders, and `BUCKET-*` shortage proposals, then marking triage resolved.
pub async fn post_mrp_exception_execute(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let has_any_omdu_perm = !principal.is_agent
        && [
            Permission::EditPlanningParams,
            Permission::ApprovePo,
            Permission::ManageProcurementMaster,
            Permission::ReleaseProduction,
            Permission::ManageMasterData,
            Permission::Admin,
        ]
        .iter()
        .any(|p| principal.actor.has_permission(*p));
    if !has_any_omdu_perm {
        return Err(ApiV2Err::forbidden(
            "Executing MRP exception actions requires human planning, procurement, or production permissions",
        ));
    }
    let req: ExecuteExceptionRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let ref_id = req.reference_id.trim();
    if ref_id.is_empty() {
        return Err(ApiV2Err::validation("reference_id must not be empty"));
    }
    let action_norm = req.action.trim().to_ascii_lowercase();
    if !matches!(
        action_norm.as_str(),
        "expedite" | "defer" | "reschedule" | "cancel" | "create_order"
    ) {
        return Err(ApiV2Err::validation(format!(
            "unsupported exception action '{}'; expected 'create_order', 'expedite', 'defer', 'reschedule', or 'cancel'",
            req.action
        )));
    }

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let req_part_opt = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new);
    let req_plant_opt = req
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    let req_qty_opt = parse_opt_positive_decimal(req.quantity.as_ref(), "quantity")?;

    let mut live_mrp_cache: Option<(HydratedTenantMrp, MrpOutput)> = None;

    let mut target_date = parse_opt_date(req.target_date.as_deref(), "target_date")?;
    if matches!(action_norm.as_str(), "expedite" | "defer" | "reschedule") && target_date.is_none() {
        // Derive recommended date from live MRP exceptions for this reference if caller omitted it.
        if let Ok((_, out)) = load_live_mrp(&mut live_mrp_cache, &db, &company, planning_date) {
            target_date = out
                .exceptions
                .iter()
                .find(|e| e.reference_id == ref_id)
                .and_then(|e| e.recommended_date);
        }
    }
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "MRP OMDU {} ({})",
                action_norm,
                req.exception_code.as_deref().unwrap_or("exception")
            )
        });

    let is_bucket_ref = ref_id.len() >= 7 && ref_id[..7].eq_ignore_ascii_case("BUCKET-");
    let (base_po_id, line_no_opt) = split_po_line_reference(ref_id);
    let event_po = if is_bucket_ref {
        None
    } else {
        PurchaseOrder::replay_from_store_for_company(db.as_ref(), &company, base_po_id).ok()
    };
    let master_po = if is_bucket_ref {
        None
    } else {
        db.with_reader(|conn| MasterStore::get::<PurchaseOrderRecord>(conn, base_po_id))
            .map_err(map_erp_err_v2)?
    };

    let outcome: ExceptionExecutionOutcome = if is_bucket_ref {
        let (hydrated, live_out) =
            load_live_mrp(&mut live_mrp_cache, &db, &company, planning_date)?;
        let matched_exc = live_out
            .exceptions
            .iter()
            .find(|e| {
                e.reference_id.eq_ignore_ascii_case(ref_id)
                    && req_part_opt.as_ref().is_none_or(|p| &e.part_id == p)
                    && req_plant_opt
                        .as_ref()
                        .is_none_or(|pl| e.plant.as_ref() == Some(pl))
            })
            .or_else(|| {
                live_out
                    .exceptions
                    .iter()
                    .find(|e| e.reference_id.eq_ignore_ascii_case(ref_id))
            });
        let plant_id = req_plant_opt
            .clone()
            .or_else(|| matched_exc.and_then(|e| e.plant.clone()))
            .unwrap_or_else(|| hydrated.default_plant.clone());
        crate::v2::ops_routes::enforce_tenant_write_any(
            &principal,
            &company,
            Some(&plant_id),
            &[
                Permission::EditPlanningParams,
                Permission::ApprovePo,
                Permission::ManageProcurementMaster,
                Permission::ReleaseProduction,
                Permission::ManageMasterData,
                Permission::Admin,
            ],
        )?;

        if action_norm == "cancel" {
            ExceptionExecutionOutcome {
                entity_kind: "mrp_bucket",
                resolved_id: ref_id.to_string(),
                event_id: None,
                updated_doc: json!({
                    "reference_id": ref_id,
                    "plant_id": plant_id,
                    "status": "cancelled",
                }),
                created_order_id: None,
                planned_order: None,
                work_order: None,
                purchase_order: None,
                stock_transfer_order: None,
            }
        } else {
            let part_id = req_part_opt
                .clone()
                .or_else(|| matched_exc.map(|e| e.part_id.clone()))
                .ok_or_else(|| {
                    ApiV2Err::validation(format!(
                        "bucket exception '{ref_id}' requires part_id or a matching live MRP bucket exception"
                    ))
                })?;
            let qty = req_qty_opt
                .or_else(|| matched_exc.map(|e| e.qty).filter(|q| *q > Decimal::ZERO))
                .unwrap_or(Decimal::ONE);
            let due_date = target_date
                .or_else(|| matched_exc.and_then(|e| e.recommended_date))
                .or_else(|| matched_exc.map(|e| e.date))
                .or_else(|| parse_bucket_date(ref_id))
                .unwrap_or(planning_date);
            target_date = Some(due_date);

            let (plo_kind, source_plant, lead_days) =
                resolve_item_planned_order_spec(hydrated, &part_id, &plant_id);
            let start_date = (due_date - Duration::days(lead_days)).min(due_date);
            let seq = db.next_sequence("PLO-EXC").map_err(map_erp_err_v2)?;
            let plo_id = format!("PLO-EXC-{seq:06}");
            let plo_rec = PlannedOrderRecord {
                id: plo_id.clone(),
                company: company.clone(),
                plant_id: plant_id.clone(),
                part_id: part_id.clone(),
                segment: matched_exc
                    .filter(|e| !e.segment.is_unrestricted())
                    .map(|e| e.segment.to_string()),
                kind: plo_kind,
                qty,
                start_date,
                due_date,
                firmed: true,
                root_pegging_ref: Some(ref_id.to_string()),
                source_plant,
                status: PlannedOrderStatus::Firmed,
                converted_ref: None,
            };
            db.with_writer_tx(|tx| {
                MasterStore::create(tx, &plo_rec)?;
                Ok(())
            })
            .map_err(map_erp_err_v2)?;

            if action_norm == "create_order" {
                convert_planned_order_for_exception(
                    &db,
                    &principal,
                    hydrated,
                    live_out,
                    &plo_rec,
                    planning_date,
                )?
            } else {
                let plo_val = serde_json::to_value(&plo_rec).unwrap_or(Value::Null);
                ExceptionExecutionOutcome {
                    entity_kind: "planned_order",
                    resolved_id: plo_id.clone(),
                    event_id: None,
                    updated_doc: plo_val.clone(),
                    created_order_id: Some(plo_id),
                    planned_order: Some(plo_val),
                    work_order: None,
                    purchase_order: None,
                    stock_transfer_order: None,
                }
            }
        }
    } else if event_po.is_some() || master_po.is_some() {
            let plant_id = event_po
                .as_ref()
                .map(|p| p.plant.clone())
                .or_else(|| master_po.as_ref().map(|m| m.data.plant_id.clone()))
                .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));

            let (ek, rid, eid, doc) = match action_norm.as_str() {
                "create_order" => {
                    return Err(ApiV2Err::validation(format!(
                        "Purchase order '{base_po_id}' already exists; create_order applies to shortages or planned orders"
                    )));
                }
                "expedite" => {
                    crate::v2::ops_routes::enforce_tenant_write_any(
                        &principal,
                        &company,
                        Some(&plant_id),
                        &[
                            Permission::EditPlanningParams,
                            Permission::ApprovePo,
                            Permission::ManageProcurementMaster,
                        ],
                    )?;
                    let new_date = target_date.ok_or_else(|| {
                        ApiV2Err::validation(format!(
                            "expedite on PO '{base_po_id}' requires target_date (YYYY-MM-DD)"
                        ))
                    })?;
                    let is_terminal = master_po.as_ref().is_some_and(|m| {
                        matches!(
                            m.data.status,
                            PurchaseOrderStatus::Closed | PurchaseOrderStatus::Cancelled
                        )
                    }) || event_po.as_ref().is_some_and(|p| {
                        matches!(p.status, PoStatus::Closed | PoStatus::Cancelled)
                    });
                    if is_terminal {
                        return Err(ApiV2Err::validation(format!(
                            "Purchase order '{base_po_id}' cannot be expedited because it is already closed or cancelled."
                        )));
                    }

                    let ev = EventEnvelope::new(
                        company.clone(),
                        Some(plant_id.clone()),
                        &principal.actor.id,
                        "v2-mrp-exception",
                        "po",
                        base_po_id,
                        "po.expedite_requested",
                        json!({
                            "po_id": base_po_id,
                            "line_no": line_no_opt,
                            "required_date": new_date.to_string(),
                            "vendor_ack_status": "expedite_requested",
                            "requested_by": principal.actor.id,
                            "reason": reason,
                        }),
                    );
                    let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
                    let ev_id = appended.first().map(|e| e.id.to_string());

                    let author = if !principal.actor.display_name.trim().is_empty() {
                        principal.actor.display_name.trim().to_string()
                    } else {
                        principal.actor.id.clone()
                    };
                    let scope_label = match line_no_opt {
                        Some(ln) => format!("line {ln}"),
                        None => "open lines".to_string(),
                    };

                    // Record the requested required_date and expedite note while keeping
                    // vendor_confirmed_date untouched until supplier confirmation arrives.
                    let doc = if let Some(stored) = master_po {
                        let mut updated = stored.data;
                        updated.required_date = Some(new_date);
                        updated.vendor_ack_status = Some("expedite_requested".to_string());
                        for line in &mut updated.lines {
                            let open = line.qty_ordered > line.qty_received;
                            let matches_line = line_no_opt.is_none_or(|ln| line.line_no == ln);
                            if open && matches_line {
                                line.required_date = Some(new_date);
                            }
                        }
                        let note_seq = updated.expedite_notes.len() + 1;
                        updated.expedite_notes.push(PoExpediteNoteRecord {
                            id: format!("EXP-{}-{note_seq:03}", updated.id),
                            created_at: Utc::now().to_rfc3339(),
                            author,
                            note: format!(
                                "Expedite requested for {scope_label} to {new_date} ({reason}) — awaiting supplier confirmation."
                            ),
                            confirmed_date: None,
                            status: Some("expedite_requested".to_string()),
                        });
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })
                        .map_err(map_erp_err_v2)?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({
                            "id": base_po_id,
                            "required_date": new_date,
                            "vendor_ack_status": "expedite_requested",
                        })
                    };
                    ("purchase_order", base_po_id.to_string(), ev_id, doc)
                }
                "defer" | "reschedule" => {
                    crate::v2::ops_routes::enforce_tenant_write_any(
                        &principal,
                        &company,
                        Some(&plant_id),
                        &[
                            Permission::EditPlanningParams,
                            Permission::ApprovePo,
                            Permission::ManageProcurementMaster,
                        ],
                    )?;
                    let new_date = target_date.ok_or_else(|| {
                        ApiV2Err::validation(format!(
                            "{action_norm} on PO '{base_po_id}' requires target_date (YYYY-MM-DD)"
                        ))
                    })?;
                    let (mut po, _) = crate::v2::ops_routes::ensure_po_in_event_store(
                        &db,
                        &principal.actor,
                        &company,
                        base_po_id,
                    )?;
                    let ev = if let Some(ln) = line_no_opt
                        && po.lines.iter().any(|l| l.line_no == ln)
                    {
                        po.reschedule(
                            &[(ln, new_date)],
                            &reason,
                            &principal.actor,
                            db.as_ref(),
                            "v2-mrp-exception",
                        )
                        .map_err(map_erp_err_v2)?
                    } else {
                        po.reschedule_all_lines(
                            new_date,
                            &reason,
                            &principal.actor,
                            db.as_ref(),
                            "v2-mrp-exception",
                        )
                        .map_err(map_erp_err_v2)?
                    };
                    let ev_id = Some(ev.id.to_string());
                    let doc = if let Some(stored) = master_po {
                        let mut updated = stored.data;
                        updated.expected_date = Some(new_date);
                        for line in &mut updated.lines {
                            let open = line.qty_ordered > line.qty_received;
                            let matches_line = line_no_opt.is_none_or(|ln| line.line_no == ln);
                            if open && matches_line {
                                line.vendor_promise_date = Some(new_date);
                            }
                        }
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })
                        .map_err(map_erp_err_v2)?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({ "id": base_po_id, "expected_date": new_date })
                    };
                    ("purchase_order", base_po_id.to_string(), ev_id, doc)
                }
                "cancel" => {
                    let is_draft_po = master_po
                        .as_ref()
                        .is_none_or(|m| m.data.status == PurchaseOrderStatus::Draft)
                        && event_po
                            .as_ref()
                            .is_none_or(|p| p.status == PoStatus::Draft);
                    let has_buyer_approval = !principal.is_agent
                        && (principal.actor.has_permission(Permission::ApprovePo)
                            || principal.actor.has_permission(Permission::Admin))
                        && principal.actor.can_access_scope(&company, Some(&plant_id));

                    if is_draft_po {
                        crate::v2::ops_routes::enforce_tenant_write_any(
                            &principal,
                            &company,
                            Some(&plant_id),
                            &[
                                Permission::EditPlanningParams,
                                Permission::ApprovePo,
                                Permission::ManageProcurementMaster,
                                Permission::Admin,
                            ],
                        )?;
                    } else if !has_buyer_approval {
                        return Err(ApiV2Err::forbidden(format!(
                            "Buyer approval (ApprovePo permission) is required to cancel issued purchase order '{base_po_id}'."
                        )));
                    }

                    let ev_id = if let Some(mut po) = event_po {
                        if has_buyer_approval {
                            let ev = po
                                .cancel(&reason, &principal.actor, db.as_ref(), "v2-mrp-exception")
                                .map_err(map_erp_err_v2)?;
                            Some(ev.id.to_string())
                        } else {
                            if po.status != PoStatus::Draft
                                || !po.receipts.is_empty()
                                || po.lines.iter().any(|l| l.received_qty > Decimal::ZERO)
                            {
                                return Err(ApiV2Err::validation(format!(
                                    "Purchase order '{base_po_id}' cannot be cancelled because it is no longer an unreceived draft."
                                )));
                            }
                            let ev = EventEnvelope::new(
                                company.clone(),
                                Some(plant_id.clone()),
                                &principal.actor.id,
                                "v2-mrp-exception",
                                "po",
                                base_po_id,
                                "po.cancelled",
                                json!({
                                    "cancelled_by": principal.actor.id,
                                    "reason": reason,
                                }),
                            );
                            let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
                            appended.first().map(|e| e.id.to_string())
                        }
                    } else {
                        if let Some(ref stored) = master_po
                            && (!matches!(
                                stored.data.status,
                                PurchaseOrderStatus::Draft | PurchaseOrderStatus::Issued
                            ) || stored.data.lines.iter().any(|l| l.qty_received > Decimal::ZERO))
                        {
                            return Err(ApiV2Err::validation(format!(
                                "Purchase order '{base_po_id}' cannot be cancelled from status '{}'.",
                                stored.data.status.as_str()
                            )));
                        }
                        let ev = EventEnvelope::new(
                            company.clone(),
                            Some(plant_id.clone()),
                            &principal.actor.id,
                            "v2-mrp-exception",
                            "po",
                            base_po_id,
                            "po.cancelled",
                            json!({
                                "cancelled_by": principal.actor.id,
                                "reason": reason,
                            }),
                        );
                        let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
                        appended.first().map(|e| e.id.to_string())
                    };
                    let doc = if let Some(stored) = master_po {
                        let mut updated = stored.data;
                        updated.status = PurchaseOrderStatus::Cancelled;
                        db.with_writer_tx(|tx| {
                            MasterStore::update(tx, &updated, stored.version)?;
                            Ok(())
                        })
                        .map_err(map_erp_err_v2)?;
                        serde_json::to_value(&updated).unwrap_or(Value::Null)
                    } else {
                        json!({ "id": base_po_id, "status": "cancelled" })
                    };
                    ("purchase_order", base_po_id.to_string(), ev_id, doc)
                }
                _ => unreachable!(),
            };
            ExceptionExecutionOutcome {
                entity_kind: ek,
                resolved_id: rid,
                event_id: eid,
                updated_doc: doc,
                created_order_id: None,
                planned_order: None,
                work_order: None,
                purchase_order: None,
                stock_transfer_order: None,
            }
        } else {
            // Check Work Orders (`EventStore` `wo.*` + `MasterStore` `WorkOrderRecord`).
            let mut ops = OpsEngine::new("v2-mrp-exception");
            ops.replay_orders_from_store(db.as_ref(), Some(&company))
                .map_err(map_erp_err_v2)?;
            let wo_key = WorkOrderId::new(ref_id);
            let event_wo = ops.work_order(&wo_key).cloned();
            let master_wo = db
                .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, ref_id))
                .map_err(map_erp_err_v2)?;

            if event_wo.is_some() || master_wo.is_some() {
                let plant_id = event_wo
                    .as_ref()
                    .map(|w| w.plant.clone())
                    .or_else(|| master_wo.as_ref().map(|m| m.data.plant_id.clone()))
                    .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str())));
                crate::v2::ops_routes::enforce_tenant_write_any(
                    &principal,
                    &company,
                    Some(&plant_id),
                    &[Permission::ReleaseProduction, Permission::EditPlanningParams],
                )?;

                let (ek, rid, eid, doc) = match action_norm.as_str() {
                    "create_order" => {
                        return Err(ApiV2Err::validation(format!(
                            "Work order '{ref_id}' already exists; create_order applies to shortages or planned orders"
                        )));
                    }
                    "expedite" | "defer" | "reschedule" => {
                        let new_due = target_date.ok_or_else(|| {
                            ApiV2Err::validation(format!(
                                "{action_norm} on WO '{ref_id}' requires target_date (YYYY-MM-DD)"
                            ))
                        })?;
                        let (old_start, old_due) = event_wo
                            .as_ref()
                            .map(|w| (w.planned_start, w.planned_due))
                            .or_else(|| master_wo.as_ref().map(|m| (m.data.start_date, m.data.due_date)))
                            .unwrap_or((new_due, new_due));
                        let span_days = (old_due - old_start).num_days().max(0);
                        let new_start = new_due - Duration::days(span_days);

                        let ev_id = if event_wo.is_some() {
                            let outcome = ops
                                .reschedule_work_order(
                                    db.as_ref(),
                                    &principal.actor,
                                    &wo_key,
                                    new_start,
                                    new_due,
                                    &reason,
                                )
                                .map_err(map_erp_err_v2)?;
                            outcome.events.first().map(|e| e.id.to_string())
                        } else {
                            let ev = EventEnvelope::new(
                                company.clone(),
                                Some(plant_id.clone()),
                                &principal.actor.id,
                                "v2-mrp-exception",
                                "wo",
                                ref_id,
                                "wo.rescheduled",
                                json!({
                                    "record": {
                                        "work_order_id": ref_id,
                                        "previous_planned_start": old_start,
                                        "previous_planned_due": old_due,
                                        "new_planned_start": new_start,
                                        "new_planned_due": new_due,
                                        "reason": reason,
                                        "rescheduled_by": principal.actor.id,
                                    }
                                }),
                            );
                            let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
                            appended.first().map(|e| e.id.to_string())
                        };
                        let doc = if let Some(stored) = master_wo {
                            let mut updated = stored.data;
                            updated.start_date = new_start;
                            updated.due_date = new_due;
                            db.with_writer_tx(|tx| {
                                MasterStore::update(tx, &updated, stored.version)?;
                                Ok(())
                            })
                            .map_err(map_erp_err_v2)?;
                            serde_json::to_value(&updated).unwrap_or(Value::Null)
                        } else {
                            json!({ "id": ref_id, "start_date": new_start, "due_date": new_due })
                        };
                        ("work_order", ref_id.to_string(), ev_id, doc)
                    }
                    "cancel" => {
                        let today = Utc::now().date_naive();
                        let ev_id = if event_wo.is_some() {
                            let outcome = ops
                                .cancel_work_order(
                                    db.as_ref(),
                                    &principal.actor,
                                    &wo_key,
                                    today,
                                    &reason,
                                )
                                .map_err(map_erp_err_v2)?;
                            outcome.events.first().map(|e| e.id.to_string())
                        } else {
                            let ev = EventEnvelope::new(
                                company.clone(),
                                Some(plant_id.clone()),
                                &principal.actor.id,
                                "v2-mrp-exception",
                                "wo",
                                ref_id,
                                "wo.cancelled",
                                json!({
                                    "cancellation": {
                                        "work_order_id": ref_id,
                                        "cancelled_date": today,
                                        "reason": reason,
                                        "actor_id": principal.actor.id,
                                    }
                                }),
                            );
                            let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
                            appended.first().map(|e| e.id.to_string())
                        };
                        let doc = if let Some(stored) = master_wo {
                            let mut updated = stored.data;
                            updated.status = MasterWorkOrderStatus::Cancelled;
                            db.with_writer_tx(|tx| {
                                MasterStore::update(tx, &updated, stored.version)?;
                                Ok(())
                            })
                            .map_err(map_erp_err_v2)?;
                            serde_json::to_value(&updated).unwrap_or(Value::Null)
                        } else {
                            json!({ "id": ref_id, "status": "cancelled" })
                        };
                        ("work_order", ref_id.to_string(), ev_id, doc)
                    }
                    _ => unreachable!(),
                };
                ExceptionExecutionOutcome {
                    entity_kind: ek,
                    resolved_id: rid,
                    event_id: eid,
                    updated_doc: doc,
                    created_order_id: None,
                    planned_order: None,
                    work_order: None,
                    purchase_order: None,
                    stock_transfer_order: None,
                }
            } else if let Some(stored_plo) = db
                .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, ref_id))
                .map_err(map_erp_err_v2)?
            {
                crate::v2::ops_routes::enforce_tenant_write_any(
                    &principal,
                    &company,
                    Some(&stored_plo.data.plant_id),
                    &[
                        Permission::EditPlanningParams,
                        Permission::ReleaseProduction,
                        Permission::ManageMasterData,
                    ],
                )?;
                if action_norm == "create_order" {
                    let (hydrated, live_out) =
                        load_live_mrp(&mut live_mrp_cache, &db, &company, planning_date)?;
                    convert_planned_order_for_exception(
                        &db,
                        &principal,
                        hydrated,
                        live_out,
                        &stored_plo.data,
                        planning_date,
                    )?
                } else {
                    let mut updated = stored_plo.data;
                    match action_norm.as_str() {
                        "cancel" => {
                            updated.status = PlannedOrderStatus::Cancelled;
                            updated.firmed = false;
                        }
                        "expedite" | "defer" | "reschedule" => {
                            let fallback_lead =
                                lookup_item_lead_time_days(&db, &updated.part_id, &updated.plant_id);
                            let (new_start, new_due) = compute_planned_order_reschedule_dates(
                                action_norm.as_str(),
                                updated.start_date,
                                updated.due_date,
                                planning_date,
                                target_date,
                                fallback_lead,
                                ref_id,
                            )?;
                            target_date = Some(new_due);
                            updated.start_date = new_start;
                            updated.due_date = new_due;
                            updated.firmed = true;
                            updated.status = PlannedOrderStatus::Firmed;
                        }
                        _ => unreachable!(),
                    }
                    db.with_writer_tx(|tx| {
                        MasterStore::update(tx, &updated, stored_plo.version)?;
                        Ok(())
                    })
                    .map_err(map_erp_err_v2)?;
                    let plo_val = serde_json::to_value(&updated).unwrap_or(Value::Null);
                    ExceptionExecutionOutcome {
                        entity_kind: "planned_order",
                        resolved_id: ref_id.to_string(),
                        event_id: None,
                        updated_doc: plo_val.clone(),
                        created_order_id: None,
                        planned_order: Some(plo_val),
                        work_order: None,
                        purchase_order: None,
                        stock_transfer_order: None,
                    }
                }
            } else {
                // Hydrate ephemeral live planned orders computed by live MD04/MD07 runs or
                // materialize a shortage order when create_order specifies part_id.
                let is_plo_ref = ref_id.len() >= 4 && ref_id[..4].eq_ignore_ascii_case("PLO-");
                let (hydrated, live_out) =
                    load_live_mrp(&mut live_mrp_cache, &db, &company, planning_date)?;
                let live_plo = live_out
                    .planned_orders
                    .iter()
                    .find(|p| p.id == ref_id)
                    .or_else(|| {
                        if !is_plo_ref {
                            return None;
                        }
                        let pid = req_part_opt.as_ref()?;
                        live_out.planned_orders.iter().find(|p| {
                            &p.part_id == pid
                                && req_plant_opt.as_ref().is_none_or(|pl| &p.plant == pl)
                        })
                    });

                if let Some(plo) = live_plo {
                    crate::v2::ops_routes::enforce_tenant_write_any(
                        &principal,
                        &company,
                        Some(&plo.plant),
                        &[
                            Permission::EditPlanningParams,
                            Permission::ReleaseProduction,
                            Permission::ManageMasterData,
                        ],
                    )?;
                    let is_sub = live_out
                        .subcontract_orders
                        .iter()
                        .any(|s| s.planned_order_id == plo.id);
                    let mut rec = PlannedOrderRecord {
                        id: plo.id.clone(),
                        company: company.clone(),
                        plant_id: plo.plant.clone(),
                        part_id: plo.part_id.clone(),
                        segment: live_out.order_segments.get(&plo.id).map(|s| s.to_string()),
                        kind: match plo.kind {
                            PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                            PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                            PlannedOrderKind::Buy => {
                                if is_sub {
                                    MasterPlannedOrderKind::Subcontract
                                } else {
                                    MasterPlannedOrderKind::Buy
                                }
                            }
                        },
                        qty: if action_norm == "create_order" {
                            req_qty_opt.map_or(plo.qty, |q| q.max(plo.qty))
                        } else {
                            plo.qty
                        },
                        start_date: plo.start_date,
                        due_date: plo.due_date,
                        firmed: true,
                        root_pegging_ref: live_out
                            .pegging_for_order(&plo.id)
                            .first()
                            .map(|l| l.root_demand_id.clone()),
                        source_plant: match &plo.kind {
                            PlannedOrderKind::Transfer { source_plant } => {
                                Some(source_plant.clone())
                            }
                            _ => None,
                        },
                        status: PlannedOrderStatus::Firmed,
                        converted_ref: None,
                    };
                    match action_norm.as_str() {
                        "cancel" => {
                            rec.status = PlannedOrderStatus::Cancelled;
                            rec.firmed = false;
                            db.with_writer_tx(|tx| {
                                MasterStore::create(tx, &rec)?;
                                Ok(())
                            })
                            .map_err(map_erp_err_v2)?;
                            let plo_val = serde_json::to_value(&rec).unwrap_or(Value::Null);
                            ExceptionExecutionOutcome {
                                entity_kind: "planned_order",
                                resolved_id: rec.id.clone(),
                                event_id: None,
                                updated_doc: plo_val.clone(),
                                created_order_id: None,
                                planned_order: Some(plo_val),
                                work_order: None,
                                purchase_order: None,
                                stock_transfer_order: None,
                            }
                        }
                        "expedite" | "defer" | "reschedule" => {
                            let resolved_target = target_date.or_else(|| {
                                live_out
                                    .exceptions
                                    .iter()
                                    .find(|e| e.reference_id == plo.id)
                                    .and_then(|e| e.recommended_date)
                            });
                            let (_, _, fallback_lead) =
                                resolve_item_planned_order_spec(hydrated, &rec.part_id, &rec.plant_id);
                            let (new_start, new_due) = compute_planned_order_reschedule_dates(
                                action_norm.as_str(),
                                rec.start_date,
                                rec.due_date,
                                planning_date,
                                resolved_target,
                                fallback_lead,
                                &plo.id,
                            )?;
                            target_date = Some(new_due);
                            rec.start_date = new_start;
                            rec.due_date = new_due;
                            rec.firmed = true;
                            rec.status = PlannedOrderStatus::Firmed;
                            db.with_writer_tx(|tx| {
                                MasterStore::create(tx, &rec)?;
                                Ok(())
                            })
                            .map_err(map_erp_err_v2)?;
                            let plo_val = serde_json::to_value(&rec).unwrap_or(Value::Null);
                            ExceptionExecutionOutcome {
                                entity_kind: "planned_order",
                                resolved_id: rec.id.clone(),
                                event_id: None,
                                updated_doc: plo_val.clone(),
                                created_order_id: Some(rec.id.clone()),
                                planned_order: Some(plo_val),
                                work_order: None,
                                purchase_order: None,
                                stock_transfer_order: None,
                            }
                        }
                        "create_order" => {
                            if let Some(d) = target_date {
                                let span = (rec.due_date - rec.start_date).num_days().max(0);
                                rec.due_date = d;
                                rec.start_date = d - Duration::days(span);
                            }
                            db.with_writer_tx(|tx| {
                                MasterStore::create(tx, &rec)?;
                                Ok(())
                            })
                            .map_err(map_erp_err_v2)?;
                            convert_planned_order_for_exception(
                                &db,
                                &principal,
                                hydrated,
                                live_out,
                                &rec,
                                planning_date,
                            )?
                        }
                        _ => unreachable!(),
                    }
                } else if action_norm == "create_order"
                    && let Some(part_id) = req_part_opt.clone()
                {
                    let plant_id = req_plant_opt
                        .clone()
                        .unwrap_or_else(|| hydrated.default_plant.clone());
                    crate::v2::ops_routes::enforce_tenant_write_any(
                        &principal,
                        &company,
                        Some(&plant_id),
                        &[
                            Permission::EditPlanningParams,
                            Permission::ApprovePo,
                            Permission::ManageProcurementMaster,
                            Permission::ReleaseProduction,
                            Permission::ManageMasterData,
                            Permission::Admin,
                        ],
                    )?;
                    let qty = req_qty_opt.unwrap_or(Decimal::ONE);
                    let due_date = target_date.unwrap_or(planning_date);
                    target_date = Some(due_date);
                    let (plo_kind, source_plant, lead_days) =
                        resolve_item_planned_order_spec(hydrated, &part_id, &plant_id);
                    let start_date = (due_date - Duration::days(lead_days)).min(due_date);
                    let seq = db.next_sequence("PLO-EXC").map_err(map_erp_err_v2)?;
                    let plo_id = format!("PLO-EXC-{seq:06}");
                    let plo_rec = PlannedOrderRecord {
                        id: plo_id,
                        company: company.clone(),
                        plant_id,
                        part_id,
                        segment: None,
                        kind: plo_kind,
                        qty,
                        start_date,
                        due_date,
                        firmed: true,
                        root_pegging_ref: Some(ref_id.to_string()),
                        source_plant,
                        status: PlannedOrderStatus::Firmed,
                        converted_ref: None,
                    };
                    db.with_writer_tx(|tx| {
                        MasterStore::create(tx, &plo_rec)?;
                        Ok(())
                    })
                    .map_err(map_erp_err_v2)?;
                    convert_planned_order_for_exception(
                        &db,
                        &principal,
                        hydrated,
                        live_out,
                        &plo_rec,
                        planning_date,
                    )?
                } else {
                    return Err(ApiV2Err::not_found(format!(
                        "document '{ref_id}' not found as PurchaseOrder, WorkOrder, or PlannedOrder"
                    )));
                }
            }
        };

    // Record resolved triage status automatically so MD07 cockpit stays synchronized.
    let triage_key = match req
        .exception_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => format!("{code}:{ref_id}"),
        None => ref_id.to_string(),
    };
    let triage_row = MrpExceptionTriageRow {
        company: company.clone(),
        exception_key: triage_key,
        status: "resolved".to_string(),
        note: Some(format!("Executed {action_norm}: {reason}")),
        updated_by: principal.actor.id.clone(),
        updated_at: Utc::now().to_rfc3339(),
    };
    let _ = db.upsert_mrp_exception_triage(&triage_row);

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.exception_executed",
            "company": company.as_str(),
            "action": action_norm,
            "entity_kind": outcome.entity_kind,
            "reference_id": outcome.resolved_id,
            "created_order_id": outcome.created_order_id,
            "target_date": target_date,
            "actor": principal.actor.id,
        }),
    );

    let mut resp = serde_json::Map::new();
    resp.insert("executed".to_string(), json!(true));
    resp.insert("status".to_string(), json!("executed"));
    resp.insert("action".to_string(), json!(action_norm));
    resp.insert("entity_kind".to_string(), json!(outcome.entity_kind));
    resp.insert("order_kind".to_string(), json!(outcome.entity_kind));
    resp.insert("reference_id".to_string(), json!(outcome.resolved_id));
    if let Some(created_id) = outcome.created_order_id {
        resp.insert("created_order_id".to_string(), json!(created_id));
    }
    if let Some(plo) = outcome.planned_order {
        resp.insert("planned_order".to_string(), plo);
    }
    if let Some(wo) = outcome.work_order {
        resp.insert("work_order".to_string(), wo);
    }
    if let Some(po) = outcome.purchase_order {
        resp.insert("purchase_order".to_string(), po);
    }
    if let Some(sto) = outcome.stock_transfer_order {
        resp.insert("stock_transfer_order".to_string(), sto);
    }
    resp.insert("target_date".to_string(), json!(target_date));
    resp.insert("event_id".to_string(), json!(outcome.event_id));
    resp.insert("triage".to_string(), json!(triage_row));
    resp.insert("document".to_string(), outcome.updated_doc);

    ok_v2(Value::Object(resp))
}

#[allow(clippy::too_many_arguments)]
fn apply_cm25_order_override(
    cfg: &ApsConfig,
    cfg_adj: &mut ApsConfig,
    wc_plant_lookup: &BTreeMap<&str, &PlantId>,
    overrides_by_order: &BTreeMap<&str, Vec<(u32, &WorkCenterId)>>,
    synthetic_to_real: &mut BTreeMap<PartId, PartId>,
    order_id: &str,
    plant: &PlantId,
    part_id: &mut PartId,
) {
    let Some(op_overrides) = overrides_by_order.get(order_id) else {
        return;
    };
    let base_rt = cfg
        .plant_routings
        .get(&(plant.clone(), part_id.clone()))
        .and_then(|v| v.first())
        .or_else(|| cfg.routings.get(part_id));
    let Some(base_rt) = base_rt else {
        return;
    };
    let mut custom_rt = base_rt.clone();
    let mut applied_any = false;
    for &(op_seq, target_wc) in op_overrides {
        if wc_plant_lookup.get(target_wc.as_str()) != Some(&plant) {
            continue;
        }
        if let Some(op) = custom_rt.operations.iter_mut().find(|o| o.seq == op_seq) {
            op.work_center_id = target_wc.clone();
            applied_any = true;
        } else if let Some(first_op) = custom_rt.operations.first_mut() {
            first_op.work_center_id = target_wc.clone();
            applied_any = true;
        }
    }
    if !applied_any {
        return;
    }
    let orig_part = part_id.clone();
    let synth_part = PartId::new(format!("{}::__cm25_ov__{}", orig_part.as_str(), order_id));
    custom_rt.part_id = synth_part.clone();
    cfg_adj
        .plant_routings
        .insert((plant.clone(), synth_part.clone()), vec![custom_rt.clone()]);
    cfg_adj.routings.insert(synth_part.clone(), custom_rt);
    if let Some(&arrival) = cfg.component_arrival_overrides.get(orig_part.as_str()) {
        cfg_adj
            .component_arrival_overrides
            .insert(synth_part.as_str().to_string(), arrival);
    }
    synthetic_to_real.insert(synth_part.clone(), orig_part);
    *part_id = synth_part;
}

fn schedule_finite_capacity_with_overrides(
    planning_date: NaiveDate,
    cfg: &ApsConfig,
    planned_orders: &[PlannedOrder],
    pegging_links: &[PeggingLink],
    overrides: &BTreeMap<(String, u32), WorkCenterId>,
) -> Result<ApsSchedule, ApiV2Err> {
    if overrides.is_empty() {
        return schedule_finite_capacity(planning_date, cfg, planned_orders, pegging_links)
            .map_err(map_erp_err_v2);
    }

    let mut overrides_by_order: BTreeMap<&str, Vec<(u32, &WorkCenterId)>> = BTreeMap::new();
    for ((order_id, op_seq), wc_id) in overrides {
        overrides_by_order
            .entry(order_id.as_str())
            .or_default()
            .push((*op_seq, wc_id));
    }

    let wc_plant_lookup: BTreeMap<&str, &PlantId> = cfg
        .work_centers
        .iter()
        .map(|wc| (wc.id.as_str(), &wc.plant))
        .collect();

    let mut cfg_adj = cfg.clone();
    let mut plos_adj = planned_orders.to_vec();
    let mut synthetic_to_real: BTreeMap<PartId, PartId> = BTreeMap::new();

    for idx in 0..cfg_adj.open_work_orders.len() {
        let order_id = cfg_adj.open_work_orders[idx].id.as_str().to_string();
        let plant = cfg_adj.open_work_orders[idx].plant.clone();
        let mut part = cfg_adj.open_work_orders[idx].part_id.clone();
        apply_cm25_order_override(
            cfg,
            &mut cfg_adj,
            &wc_plant_lookup,
            &overrides_by_order,
            &mut synthetic_to_real,
            &order_id,
            &plant,
            &mut part,
        );
        cfg_adj.open_work_orders[idx].part_id = part;
    }
    for plo in &mut plos_adj {
        let order_id = plo.id.clone();
        let plant = plo.plant.clone();
        apply_cm25_order_override(
            cfg,
            &mut cfg_adj,
            &wc_plant_lookup,
            &overrides_by_order,
            &mut synthetic_to_real,
            &order_id,
            &plant,
            &mut plo.part_id,
        );
    }

    let mut sched =
        schedule_finite_capacity(planning_date, &cfg_adj, &plos_adj, pegging_links)
            .map_err(map_erp_err_v2)?;

    if !synthetic_to_real.is_empty() {
        for op in &mut sched.operations {
            if let Some(real) = synthetic_to_real.get(&op.part_id) {
                op.part_id = real.clone();
            }
        }
        for ctp in sched.order_ctps.values_mut() {
            if let Some(real) = synthetic_to_real.get(&ctp.part_id) {
                ctp.part_id = real.clone();
            }
            if let Some(ref block_part) = ctp.blocking_component
                && let Some(real) = synthetic_to_real.get(block_part)
            {
                ctp.blocking_component = Some(real.clone());
            }
        }
        for mwc in &mut sched.material_wait_constraints {
            if let Some(real) = synthetic_to_real.get(&mwc.blocking_part_id) {
                mwc.blocking_part_id = real.clone();
            }
        }
        for exc in &mut sched.exceptions {
            for (synth, real) in &synthetic_to_real {
                if exc.message.contains(synth.as_str()) {
                    exc.message = exc.message.replace(synth.as_str(), real.as_str());
                }
            }
        }
    }

    Ok(sched)
}

fn build_cm25_response(
    hydrated: &HydratedTenantMrp,
    planning_date: NaiveDate,
    plant_filter: Option<&PlantId>,
) -> Result<Value, ApiV2Err> {
    let mrp_out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
    let aps_opt = match &hydrated.aps_config {
        Some(cfg) => Some(schedule_finite_capacity_with_overrides(
            planning_date,
            cfg,
            &mrp_out.planned_orders,
            &mrp_out.pegging_links,
            &hydrated.cm25_wc_overrides,
        )?),
        None => None,
    };

    let wc_plant_map: BTreeMap<&str, &PlantId> = hydrated
        .master_wcs
        .iter()
        .map(|w| (w.id.as_str(), &w.plant_id))
        .collect();

    let mut work_centers_json: Vec<Value> = Vec::new();
    let mut bottlenecks: Vec<(Decimal, Value)> = Vec::new();

    for wc in &hydrated.master_wcs {
        if let Some(pf) = plant_filter
            && &wc.plant_id != pf
        {
            continue;
        }
        let ext = hydrated
            .aps_config
            .as_ref()
            .and_then(|c| c.wc_extensions.get(&wc.id))
            .cloned()
            .unwrap_or_default();
        let effective_cap = ext.effective_daily_capacity_minutes(wc.daily_capacity_minutes.max(1));
        let load = aps_opt
            .as_ref()
            .and_then(|s| s.work_center_loads.get(&WorkCenterId::new(&wc.id)));

        let peak_finite = load
            .map(|l| l.peak_finite_load_pct)
            .unwrap_or(Decimal::ZERO);
        let peak_unconstrained = load
            .map(|l| l.peak_unconstrained_load_pct)
            .unwrap_or(Decimal::ZERO);
        let avg_finite = load
            .map(|l| l.avg_finite_utilization_pct)
            .unwrap_or(Decimal::ZERO);
        let overloaded_days = load.map(|l| l.overloaded_days).unwrap_or(0);
        let daily_buckets = load.map(|l| &l.daily_buckets);

        work_centers_json.push(json!({
            "id": wc.id,
            "work_center_id": wc.id,
            "code": wc.code,
            "name": wc.name,
            "plant_id": wc.plant_id,
            "daily_capacity_minutes": wc.daily_capacity_minutes,
            "machine_count": ext.machine_count,
            "shifts_per_day": ext.shifts_per_day,
            "effective_daily_capacity_minutes": effective_cap,
            "alternate_wc_id": ext.alternate_wc_id,
            "labor_rate_per_hr": wc.labor_rate_per_hr.to_string(),
            "setup_rate_per_hr": ext.setup_rate_per_hr.map(|d| d.to_string()),
            "machine_overhead_rate_per_hr": wc.machine_overhead_rate_per_hr.to_string(),
            "peak_finite_load_pct": peak_finite.to_string(),
            "peak_unconstrained_load_pct": peak_unconstrained.to_string(),
            "avg_finite_utilization_pct": avg_finite.to_string(),
            "overloaded_days": overloaded_days,
            "daily_buckets": daily_buckets.cloned().unwrap_or_default(),
        }));

        if overloaded_days > 0 || peak_unconstrained > Decimal::from(100) {
            bottlenecks.push((
                peak_unconstrained,
                json!({
                    "work_center_id": wc.id,
                    "name": wc.name,
                    "plant_id": wc.plant_id,
                    "alternate_wc_id": ext.alternate_wc_id,
                    "overloaded_days": overloaded_days,
                    "peak_finite_load_pct": peak_finite.to_string(),
                    "peak_unconstrained_load_pct": peak_unconstrained.to_string(),
                }),
            ));
        }
    }
    bottlenecks.sort_by(|a, b| b.0.cmp(&a.0));
    let bottleneck_work_centers: Vec<Value> = bottlenecks.into_iter().map(|(_, v)| v).collect();

    let priority_rank = |priority: &str, is_rush: bool| -> u8 {
        ApsConfig::priority_rank_from_label(priority, is_rush)
    };
    let scheduled_operations: Vec<Value> = aps_opt
        .as_ref()
        .map(|sched| {
            let mut ops_filtered: Vec<_> = sched
                .operations
                .iter()
                .filter(|op| match plant_filter {
                    Some(pf) => wc_plant_map
                        .get(op.work_center_id.as_str())
                        .is_none_or(|p| *p == pf),
                    None => true,
                })
                .map(|op| {
                    let (priority, is_rush) = hydrated
                        .wo_priority_by_id
                        .get(&op.order_id)
                        .cloned()
                        .unwrap_or_else(|| ("normal".to_string(), false));
                    (op, priority, is_rush)
                })
                .collect();
            ops_filtered.sort_by(|(a_op, a_prio, a_rush), (b_op, b_prio, b_rush)| {
                a_op.work_center_id
                    .as_str()
                    .cmp(b_op.work_center_id.as_str())
                    .then_with(|| b_rush.cmp(a_rush))
                    .then_with(|| {
                        priority_rank(a_prio, *a_rush).cmp(&priority_rank(b_prio, *b_rush))
                    })
                    .then_with(|| a_op.start_date.cmp(&b_op.start_date))
                    .then_with(|| a_op.seq.cmp(&b_op.seq))
                    .then_with(|| a_op.order_id.cmp(&b_op.order_id))
            });
            ops_filtered
                .into_iter()
                .map(|(op, priority, is_rush)| {
                    let ctp = sched.order_ctps.get(&op.order_id);
                    let plant = wc_plant_map.get(op.work_center_id.as_str()).copied();
                    json!({
                        "order_id": op.order_id,
                        "is_firm_work_order": op.is_firm_work_order,
                        "part_id": op.part_id,
                        "plant_id": plant,
                        "seq": op.seq,
                        "op_seq": op.seq,
                        "work_center_id": op.work_center_id,
                        "start_date": op.start_date,
                        "end_date": op.end_date,
                        "active_minutes": op.active_minutes.to_string(),
                        "daily_allocations": op.daily_allocations,
                        "priority": priority,
                        "priority_rank": priority_rank(&priority, is_rush),
                        "is_rush": is_rush,
                        "on_time": ctp.map(|c| c.on_time),
                        "delay_days": ctp.map(|c| c.delay_days),
                        "ctp_date": ctp.map(|c| c.ctp_date),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let pm_outages: Vec<&PmBreakdownOutage> = hydrated
        .pm_outages
        .iter()
        .filter(|o| match (plant_filter, &o.plant) {
            (Some(pf), Some(op)) => op == pf,
            _ => true,
        })
        .collect();

    Ok(json!({
        "company": hydrated.company.as_str(),
        "plant_filter": plant_filter,
        "planning_date": planning_date,
        "work_centers": work_centers_json,
        "scheduled_operations": scheduled_operations,
        "pm_outages": pm_outages,
        "bottleneck_work_centers": bottleneck_work_centers,
        "order_ctps": aps_opt.as_ref().map(|s| &s.order_ctps),
        "exceptions": aps_opt.as_ref().map(|s| &s.exceptions).cloned().unwrap_or_default(),
        "material_wait_constraints": aps_opt
            .as_ref()
            .map(|s| &s.material_wait_constraints)
            .cloned()
            .unwrap_or_default(),
    }))
}

/// `GET /api/v2/tenants/{tenant}/mrp/cm25?company=&plant=&planning_date=`
pub async fn get_mrp_cm25(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<Cm25Query>,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, query.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let plant_filter = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PlantId::new);
    if let Some(ref pl) = plant_filter
        && !principal.actor.can_access_scope(&company, Some(pl))
    {
        return Err(ApiV2Err::forbidden(format!(
            "plant '{}' is outside caller scope",
            pl.as_str()
        )));
    }

    let planning_date = parse_planning_date(query.planning_date.as_deref())?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        plant_filter.as_ref().map(PlantId::as_str),
        planning_date,
        None,
    )?;

    let payload = build_cm25_response(&hydrated, planning_date, plant_filter.as_ref())?;
    ok_v2(payload)
}

/// `POST /api/v2/tenants/{tenant}/mrp/cm25/dispatch`
///
/// Dispatches a work order or planned order operation onto its target/alternate work center and/or
/// rescheduled date slot, persisting changes into `EventStore` + `MasterStore` and returning the
/// recomputed finite-capacity CM25 schedule.
pub async fn post_mrp_cm25_dispatch(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent || !principal.actor.has_permission(Permission::ReleaseProduction) {
        return Err(ApiV2Err::forbidden(
            "Dispatching CM25 operations requires human ReleaseProduction permission",
        ));
    }
    let req: DispatchCm25Request = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let target_wc_id = req.work_center_id.trim();
    if target_wc_id.is_empty() {
        return Err(ApiV2Err::validation("work_center_id must not be empty"));
    }
    let target_wc = db
        .with_reader(|conn| MasterStore::get::<WorkCenterRecord>(conn, target_wc_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!("work center '{target_wc_id}' not found"))
        })?
        .data;
    if target_wc.company != company {
        return Err(ApiV2Err::not_found(format!(
            "work center '{target_wc_id}' not found in company '{}'",
            company.as_str()
        )));
    }
    enforce_tenant_write(
        &principal,
        &company,
        Some(&target_wc.plant_id),
        Permission::ReleaseProduction,
    )?;

    let wo_id_opt = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let plo_id_opt = req
        .planned_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if wo_id_opt.is_none() && plo_id_opt.is_none() {
        return Err(ApiV2Err::validation(
            "CM25 dispatch requires either work_order_id or planned_order_id",
        ));
    }

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let new_start_opt = parse_opt_date(req.start_date.as_deref(), "start_date")?;
    let new_due_opt = parse_opt_date(req.due_date.as_deref(), "due_date")?;
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("CM25 finite-capacity dispatch")
        .to_string();

    let (dispatched_order_id, order_kind, part_id, plant_id, final_start, final_due) =
        if let Some(ref wo_id) = wo_id_opt {
            let mut ops = OpsEngine::new("v2-cm25-dispatch");
            ops.replay_orders_from_store(db.as_ref(), Some(&company))
                .map_err(map_erp_err_v2)?;
            let wo_key = WorkOrderId::new(wo_id);
            let event_wo = ops.work_order(&wo_key).cloned();
            let master_wo = db
                .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, wo_id))
                .map_err(map_erp_err_v2)?;
            if event_wo.is_none() && master_wo.is_none() {
                return Err(ApiV2Err::not_found(format!(
                    "work order '{wo_id}' not found"
                )));
            }
            let (pid, pl, old_start, old_due) = match (&event_wo, &master_wo) {
                (Some(w), _) => (w.part_id.clone(), w.plant.clone(), w.planned_start, w.planned_due),
                (None, Some(m)) => (
                    m.data.item_id.clone(),
                    m.data.plant_id.clone(),
                    m.data.start_date,
                    m.data.due_date,
                ),
                (None, None) => unreachable!(),
            };
            if target_wc.plant_id != pl {
                return Err(ApiV2Err::validation(format!(
                    "Work center '{}' belongs to plant '{}', not order plant '{}'",
                    target_wc_id,
                    target_wc.plant_id.as_str(),
                    pl.as_str()
                )));
            }
            enforce_tenant_write(
                &principal,
                &company,
                Some(&pl),
                Permission::ReleaseProduction,
            )?;
            let span = (old_due - old_start).num_days().max(0);
            let final_start = new_start_opt.unwrap_or_else(|| {
                new_due_opt
                    .map(|d| d - Duration::days(span))
                    .unwrap_or(old_start)
            });
            let final_due = new_due_opt.unwrap_or_else(|| {
                if final_start > old_due {
                    final_start + Duration::days(span)
                } else {
                    old_due
                }
            });
            if final_start != old_start || final_due != old_due {
                if event_wo.is_some() {
                    ops.reschedule_work_order(
                        db.as_ref(),
                        &principal.actor,
                        &wo_key,
                        final_start,
                        final_due,
                        &reason,
                    )
                    .map_err(map_erp_err_v2)?;
                }
                if let Some(stored) = master_wo {
                    let mut updated = stored.data;
                    updated.start_date = final_start;
                    updated.due_date = final_due;
                    db.with_writer_tx(|tx| {
                        MasterStore::update(tx, &updated, stored.version)?;
                        Ok(())
                    })
                    .map_err(map_erp_err_v2)?;
                }
            }
            (wo_id.clone(), "work_order", pid, pl, final_start, final_due)
        } else {
            let plo_id = plo_id_opt.as_ref().expect("checked non-empty");
            let existing_plo = db
                .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, plo_id))
                .map_err(map_erp_err_v2)?;
            let (pid, pl, kind, qty, old_start, old_due, seg, src_plant) =
                if let Some(ref stored) = existing_plo {
                    (
                        stored.data.part_id.clone(),
                        stored.data.plant_id.clone(),
                        stored.data.kind,
                        stored.data.qty,
                        stored.data.start_date,
                        stored.data.due_date,
                        stored.data.segment.clone(),
                        stored.data.source_plant.clone(),
                    )
                } else {
                    let hydrated =
                        hydrate_live_tenant_mrp(&db, &company, None, planning_date, None)?;
                    let live = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
                    let plo = live
                        .planned_orders
                        .iter()
                        .find(|p| &p.id == plo_id)
                        .ok_or_else(|| {
                            ApiV2Err::not_found(format!("planned order '{plo_id}' not found"))
                        })?;
                    let mk = match plo.kind {
                        PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                        PlannedOrderKind::Buy => MasterPlannedOrderKind::Buy,
                        PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                    };
                    let sp = match &plo.kind {
                        PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                        _ => None,
                    };
                    (
                        plo.part_id.clone(),
                        plo.plant.clone(),
                        mk,
                        plo.qty,
                        plo.start_date,
                        plo.due_date,
                        live.order_segments.get(&plo.id).map(|s| s.to_string()),
                        sp,
                    )
                };
            if target_wc.plant_id != pl {
                return Err(ApiV2Err::validation(format!(
                    "Work center '{}' belongs to plant '{}', not order plant '{}'",
                    target_wc_id,
                    target_wc.plant_id.as_str(),
                    pl.as_str()
                )));
            }
            enforce_tenant_write(
                &principal,
                &company,
                Some(&pl),
                Permission::ReleaseProduction,
            )?;
            let span = (old_due - old_start).num_days().max(0);
            let final_start = new_start_opt.unwrap_or_else(|| {
                new_due_opt
                    .map(|d| d - Duration::days(span))
                    .unwrap_or(old_start)
            });
            let final_due = new_due_opt.unwrap_or_else(|| {
                if final_start > old_due {
                    final_start + Duration::days(span)
                } else {
                    old_due
                }
            });
            let firmed_rec = PlannedOrderRecord {
                id: plo_id.clone(),
                company: company.clone(),
                plant_id: pl.clone(),
                part_id: pid.clone(),
                segment: seg,
                kind,
                qty,
                start_date: final_start,
                due_date: final_due,
                firmed: true,
                root_pegging_ref: None,
                source_plant: src_plant,
                status: PlannedOrderStatus::Firmed,
                converted_ref: None,
            };
            db.with_writer_tx(|tx| {
                if let Some(stored) = existing_plo {
                    MasterStore::update(tx, &firmed_rec, stored.version)?;
                } else {
                    MasterStore::create(tx, &firmed_rec)?;
                }
                Ok(())
            })
            .map_err(map_erp_err_v2)?;
            (
                plo_id.clone(),
                "planned_order",
                pid,
                pl,
                final_start,
                final_due,
            )
        };

    // Resolve operation sequence read-only from the matching routing and persist a per-order
    // `aps.work_center_override` event so the master RoutingRecord stays unchanged.
    let all_routings = list_all_master_stored::<RoutingRecord>(&db, &company)?;
    let target_routing = all_routings
        .iter()
        .find(|r| r.data.item_id == part_id && r.data.plant_id == plant_id)
        .or_else(|| all_routings.iter().find(|r| r.data.item_id == part_id));

    let dispatched_op_seq = if let Some(stored_rt) = target_routing {
        match req.op_seq {
            Some(seq) => stored_rt
                .data
                .ops
                .iter()
                .find(|o| o.op_seq == seq)
                .map(|o| o.op_seq)
                .or_else(|| stored_rt.data.ops.first().map(|o| o.op_seq))
                .unwrap_or(seq),
            None => stored_rt.data.ops.first().map(|o| o.op_seq).unwrap_or(10),
        }
    } else {
        req.op_seq.unwrap_or(10)
    };

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant_id.clone()),
        &principal.actor.id,
        "v2-cm25-dispatch",
        "cm25",
        &dispatched_order_id,
        "aps.work_center_override",
        json!({
            "order_id": dispatched_order_id,
            "order_kind": order_kind,
            "part_id": part_id,
            "plant_id": plant_id,
            "work_center_id": target_wc_id,
            "op_seq": dispatched_op_seq,
            "start_date": final_start,
            "due_date": final_due,
            "reason": reason,
        }),
    );
    let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
    let event_id = appended.first().map(|e| e.id.to_string());

    let refreshed = hydrate_live_tenant_mrp(
        &db,
        &company,
        Some(plant_id.as_str()),
        planning_date,
        None,
    )?;
    let schedule = build_cm25_response(&refreshed, planning_date, Some(&plant_id))?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "cm25.operation_dispatched",
            "company": company.as_str(),
            "order_id": dispatched_order_id,
            "work_center_id": target_wc_id,
            "op_seq": dispatched_op_seq,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({
        "dispatched": true,
        "order_id": dispatched_order_id,
        "order_kind": order_kind,
        "part_id": part_id,
        "plant_id": plant_id,
        "work_center_id": target_wc_id,
        "op_seq": dispatched_op_seq,
        "start_date": final_start,
        "due_date": final_due,
        "event_id": event_id,
        "schedule": schedule,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/what-if`
///
/// Runs a non-mutating forked-store multi-plant What-If simulation over live `TenantDb` +
/// `MasterStore` state via `bomcad_mrp::run_what_if_v2_diff_with_aps` (pure multi-plant v2 diff!).
pub async fn post_mrp_what_if(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: WhatIfRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    enforce_tenant_read(&principal, &company)?;

    let planning_date = parse_planning_date(req.planning_date.as_deref())?;

    // Fork live TenantDb into an isolated in-memory store so simulation NEVER touches production.
    let forked_store = InMemoryEventStore::fork_from(db.as_ref()).map_err(map_erp_err_v2)?;
    let hydrated = hydrate_live_tenant_mrp(
        &db,
        &company,
        req.plant.as_deref(),
        planning_date,
        Some(&forked_store),
    )?;

    let baseline_v2 = hydrated.mrp_v2;
    let baseline_aps_cfg = if req.include_aps {
        hydrated.aps_config
    } else {
        None
    };

    let what_if = run_what_if_v2_diff_with_aps(
        &req.scenario_name,
        &baseline_v2,
        baseline_aps_cfg.as_ref(),
        &req.deltas,
    )
    .map_err(map_erp_err_v2)?;

    let baseline_orders = what_if.baseline_mrp.planned_orders.len();
    let scenario_orders = what_if.scenario_mrp.planned_orders.len();
    let baseline_spend = what_if.diff.baseline_total_spend;
    let scenario_spend = what_if.diff.scenario_total_spend;
    let baseline_exceptions = what_if.baseline_mrp.exceptions.len();
    let scenario_exceptions = what_if.scenario_mrp.exceptions.len();

    ok_v2(json!({
        "scenario_name": req.scenario_name,
        "company": hydrated.company.as_str(),
        "planning_date": planning_date,
        "forked_read_only": true,
        "pm_outages": hydrated.pm_outages,
        "summary": {
            "baseline_planned_orders": baseline_orders,
            "scenario_planned_orders": scenario_orders,
            "planned_orders_delta": what_if.diff.planned_order_count_delta,
            "baseline_estimated_spend": baseline_spend.to_string(),
            "scenario_estimated_spend": scenario_spend.to_string(),
            "estimated_spend_delta": what_if.diff.delta_spend.to_string(),
            "baseline_exceptions": baseline_exceptions,
            "scenario_exceptions": scenario_exceptions,
        },
        "diff": what_if.diff,
        "baseline_mrp": what_if.baseline_mrp,
        "scenario_mrp": what_if.scenario_mrp,
        "baseline_aps": what_if.baseline_aps,
        "scenario_aps": what_if.scenario_aps,
    }))
}

// ============================================================================
// Planned Order Lifecycle: Convert (WO/PR/PO/STO), Firm, Unfirm, Split, Batch
// ============================================================================

/// Explodes an active BOM recursively through any phantom assemblies (`line.is_phantom` or
/// `ItemKind::Phantom` / `SpecialProcurement::Phantom50`), applying component scrap (`1 + pct/100`),
/// skipping expired lines and negative by-products, to produce exact WO `RESB` component reservations.
fn explode_wo_component_reservations(
    hydrated: &HydratedTenantMrp,
    parent_id: &PartId,
    plant_id: &PlantId,
    order_qty: Decimal,
    start_date: NaiveDate,
) -> Vec<ComponentReservation> {
    let mut totals_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();
    let mut visited: BTreeSet<PartId> = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn recurse(
        hydrated: &HydratedTenantMrp,
        parent: &PartId,
        plant: &PlantId,
        parent_qty: Decimal,
        start_date: NaiveDate,
        visited: &mut BTreeSet<PartId>,
        totals: &mut BTreeMap<PartId, Decimal>,
    ) {
        if !visited.insert(parent.clone()) {
            return;
        }
        let Some(boms) = hydrated.active_boms.get(&(parent.clone(), plant.clone())) else {
            visited.remove(parent);
            return;
        };
        for bom in boms {
            if bom.valid_from.is_some_and(|vf| start_date < vf)
                || bom.valid_to.is_some_and(|vt| start_date > vt)
            {
                continue;
            }
            let base_qty = if bom.base_qty > Decimal::ZERO {
                bom.base_qty
            } else {
                Decimal::ONE
            };
            for line in &bom.lines {
                if line.is_optional || line.is_by_product || line.qty_per <= Decimal::ZERO {
                    continue;
                }
                if line.effective_from.is_some_and(|ef| start_date < ef)
                    || line.effective_to.is_some_and(|et| start_date > et)
                {
                    continue;
                }
                let scrap_factor = Decimal::ONE + pct_points_to_fraction(line.component_scrap_pct);
                let line_qty = ((line.qty_per / base_qty) * scrap_factor * parent_qty).normalize();
                if line_qty <= Decimal::ZERO {
                    continue;
                }
                let child_is_phantom = line.is_phantom
                    || hydrated
                        .items_by_id
                        .get(&line.component_item_id)
                        .is_some_and(|it| {
                            matches!(it.kind, ItemKind::Phantom)
                                || it.plant_mrp.get(plant.as_str()).is_some_and(|s| {
                                    matches!(s.special_procurement, SpecialProcurement::Phantom50)
                                })
                        });
                if child_is_phantom
                    && hydrated
                        .active_boms
                        .contains_key(&(line.component_item_id.clone(), plant.clone()))
                {
                    recurse(
                        hydrated,
                        &line.component_item_id,
                        plant,
                        line_qty,
                        start_date,
                        visited,
                        totals,
                    );
                } else {
                    *totals
                        .entry(line.component_item_id.clone())
                        .or_insert(Decimal::ZERO) += line_qty;
                }
            }
        }
        visited.remove(parent);
    }

    recurse(
        hydrated,
        parent_id,
        plant_id,
        order_qty,
        start_date,
        &mut visited,
        &mut totals_by_part,
    );

    totals_by_part
        .into_iter()
        .map(|(comp_id, req_qty)| {
            let item = hydrated.items_by_id.get(&comp_id);
            let comp_cost = item
                .map(|c| c.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            let comp_unit = item.map(|c| c.base_unit).unwrap_or(Unit::Ea);
            ComponentReservation {
                part_id: comp_id,
                required_qty: Qty::new(req_qty.normalize(), comp_unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: comp_cost,
                storage_location: StorageLocation::new("MAIN"),
                backflush: false,
            }
        })
        .collect()
}

fn build_wo_components_from_active_bom(
    hydrated: &HydratedTenantMrp,
    matched_bom: Option<&BomRecord>,
    plant_id: &PlantId,
    order_qty: Decimal,
    start_date: NaiveDate,
) -> Vec<WorkOrderComponentRecord> {
    let Some(root_bom) = matched_bom else {
        return Vec::new();
    };
    let mut totals_by_part: BTreeMap<PartId, (Decimal, Unit)> = BTreeMap::new();
    let mut visited: BTreeSet<PartId> = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn explode_bom(
        hydrated: &HydratedTenantMrp,
        bom: &BomRecord,
        plant: &PlantId,
        parent_qty: Decimal,
        start_date: NaiveDate,
        visited: &mut BTreeSet<PartId>,
        totals: &mut BTreeMap<PartId, (Decimal, Unit)>,
    ) {
        if !visited.insert(bom.parent_item_id.clone()) {
            return;
        }
        let base_qty = if bom.base_qty > Decimal::ZERO {
            bom.base_qty
        } else {
            Decimal::ONE
        };
        for line in &bom.lines {
            if line.is_optional || line.is_by_product || line.qty_per <= Decimal::ZERO {
                continue;
            }
            if line.effective_from.is_some_and(|ef| start_date < ef)
                || line.effective_to.is_some_and(|et| start_date > et)
            {
                continue;
            }
            let scrap_factor = Decimal::ONE + pct_points_to_fraction(line.component_scrap_pct);
            let line_qty = ((line.qty_per / base_qty) * scrap_factor * parent_qty)
                .round_dp(6)
                .normalize();
            if line_qty <= Decimal::ZERO {
                continue;
            }
            let child_is_phantom = line.is_phantom
                || hydrated
                    .items_by_id
                    .get(&line.component_item_id)
                    .is_some_and(|it| {
                        matches!(it.kind, ItemKind::Phantom)
                            || it.plant_mrp.get(plant.as_str()).is_some_and(|s| {
                                matches!(s.special_procurement, SpecialProcurement::Phantom50)
                            })
                    });
            if child_is_phantom
                && let Some(child_bom) = hydrated
                    .active_boms
                    .get(&(line.component_item_id.clone(), plant.clone()))
                    .and_then(|list| {
                        list.iter()
                            .find(|b| {
                                b.valid_from.is_none_or(|vf| start_date >= vf)
                                    && b.valid_to.is_none_or(|vt| start_date <= vt)
                            })
                            .or_else(|| list.first())
                    })
            {
                explode_bom(
                    hydrated,
                    child_bom,
                    plant,
                    line_qty,
                    start_date,
                    visited,
                    totals,
                );
            } else {
                let entry = totals
                    .entry(line.component_item_id.clone())
                    .or_insert((Decimal::ZERO, line.unit));
                entry.0 = (entry.0 + line_qty).round_dp(6).normalize();
            }
        }
        visited.remove(&bom.parent_item_id);
    }

    explode_bom(
        hydrated,
        root_bom,
        plant_id,
        order_qty,
        start_date,
        &mut visited,
        &mut totals_by_part,
    );

    totals_by_part
        .into_iter()
        .map(|(part_id, (req_qty, unit))| {
            let description = hydrated
                .items_by_id
                .get(&part_id)
                .map(|i| {
                    if !i.name.trim().is_empty() {
                        i.name.trim().to_string()
                    } else if !i.description.trim().is_empty() {
                        i.description.trim().to_string()
                    } else {
                        i.id.as_str().to_string()
                    }
                })
                .unwrap_or_else(|| part_id.as_str().to_string());
            WorkOrderComponentRecord {
                part_id,
                description,
                qty_required: req_qty,
                qty_issued: Decimal::ZERO,
                unit,
            }
        })
        .collect()
}

struct ConvertedOrderOutcome {
    planned_order_id: String,
    converted_kind: &'static str,
    converted_id: String,
    planned_order: PlannedOrderRecord,
    document: Value,
}

#[allow(clippy::too_many_arguments)]
fn convert_single_planned_order(
    db: &TenantDb,
    principal: &bomcad_auth::AuthenticatedPrincipal,
    hydrated: &HydratedTenantMrp,
    live_out: &MrpOutput,
    planned_order_id: &str,
    planning_date: NaiveDate,
    req: &ConvertPlannedOrderRequest,
) -> Result<ConvertedOrderOutcome, ApiV2Err> {
    let company = &hydrated.company;

    // 1. Locate planned order: MasterStore -> live `MrpOutput` -> explicit body fields.
    let existing_master = db
        .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, planned_order_id))
        .map_err(map_erp_err_v2)?;

    if let Some(ref stored) = existing_master
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(ApiV2Err::conflict(format!(
            "planned order '{planned_order_id}' has already been converted to '{}'",
            stored.data.converted_ref.as_deref().unwrap_or("unknown")
        )));
    }

    let (
        part_id,
        plant_id,
        order_kind,
        is_master_subcon,
        qty,
        start_date,
        due_date,
        segment_str,
        root_pegging_ref,
    ) = if let Some(ref stored) = existing_master {
        let k = match stored.data.kind {
            MasterPlannedOrderKind::Make => PlannedOrderKind::Make,
            MasterPlannedOrderKind::Buy | MasterPlannedOrderKind::Subcontract => {
                PlannedOrderKind::Buy
            }
            MasterPlannedOrderKind::Transfer => PlannedOrderKind::Transfer {
                source_plant: stored
                    .data
                    .source_plant
                    .clone()
                    .unwrap_or_else(|| hydrated.default_plant.clone()),
            },
        };
        (
            stored.data.part_id.clone(),
            stored.data.plant_id.clone(),
            k,
            matches!(stored.data.kind, MasterPlannedOrderKind::Subcontract),
            stored.data.qty,
            stored.data.start_date,
            stored.data.due_date,
            stored.data.segment.clone(),
            stored.data.root_pegging_ref.clone(),
        )
    } else if let Some(plo) = live_out
        .planned_orders
        .iter()
        .find(|p| p.id == planned_order_id)
    {
        let seg = live_out.order_segments.get(&plo.id).map(|s| s.to_string());
        let is_sub = live_out
            .subcontract_orders
            .iter()
            .any(|s| s.planned_order_id == plo.id);
        let root_ref = live_out
            .pegging_for_order(&plo.id)
            .first()
            .map(|l| l.root_demand_id.clone());
        (
            plo.part_id.clone(),
            plo.plant.clone(),
            plo.kind.clone(),
            is_sub,
            plo.qty,
            plo.start_date,
            plo.due_date,
            seg,
            root_ref,
        )
    } else if let (Some(pid_str), Some(qty_str)) = (&req.part_id, &req.qty) {
        let parsed_qty = qty_str
            .trim()
            .parse::<Decimal>()
            .map_err(|_| ApiV2Err::validation(format!("invalid qty '{qty_str}'")))?;
        if parsed_qty <= Decimal::ZERO {
            return Err(ApiV2Err::validation("qty must be positive"));
        }
        let start = parse_planning_date(req.start_date.as_deref())?;
        let due = parse_planning_date(req.due_date.as_deref())?;
        let plant = req
            .plant
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PlantId::new)
            .unwrap_or_else(|| hydrated.default_plant.clone());
        let kind = match req
            .target
            .as_deref()
            .unwrap_or("pr")
            .to_ascii_lowercase()
            .as_str()
        {
            "wo" | "work_order" => PlannedOrderKind::Make,
            "sto" | "stock_transfer_order" | "transfer" => PlannedOrderKind::Transfer {
                source_plant: req
                    .source_plant
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PlantId::new)
                    .unwrap_or_else(|| hydrated.default_plant.clone()),
            },
            _ => PlannedOrderKind::Buy,
        };
        (
            PartId::new(pid_str),
            plant,
            kind,
            req.is_subcontract.unwrap_or(false),
            parsed_qty,
            start,
            due,
            None,
            None,
        )
    } else {
        return Err(ApiV2Err::not_found(format!(
            "planned order '{planned_order_id}' not found in MasterStore or live MRP output"
        )));
    };

    let item_rec = hydrated.items_by_id.get(&part_id);
    let plant_settings = item_rec.and_then(|i| i.plant_mrp.get(plant_id.as_str()));
    let is_subcontract = req.is_subcontract.unwrap_or(false)
        || is_master_subcon
        || plant_settings.is_some_and(|s| {
            matches!(s.special_procurement, SpecialProcurement::Subcontract30)
        });

    let target_norm = req
        .target
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match order_kind {
            PlannedOrderKind::Make => "wo".to_string(),
            PlannedOrderKind::Transfer { .. } => "sto".to_string(),
            PlannedOrderKind::Buy => {
                if is_subcontract {
                    "po".to_string()
                } else {
                    "pr".to_string()
                }
            }
        });

    let unit = item_rec.map(|i| i.base_unit).unwrap_or(Unit::Ea);
    let unit_cost = item_rec
        .map(|i| i.standard_unit_cost_6dp)
        .unwrap_or(Decimal::ZERO);
    let preferred_vendor = req
        .vendor_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(VendorId::new)
        .or_else(|| {
            live_out
                .planned_order_vendors
                .get(planned_order_id)
                .map(VendorId::new)
        })
        .or_else(|| plant_settings.and_then(|s| s.preferred_vendor_id.clone()));

    let segment = parse_planning_segment(segment_str.as_deref());
    let (seg_so_id, seg_wbs_id) = match &segment {
        PlanningSegment::SalesOrderMto(so) => (Some(so.clone()), None),
        PlanningSegment::ProjectWbs(wbs) => (None, Some(WbsId::new(wbs))),
        _ => (None, None),
    };

    let (converted_kind, converted_id, created_doc): (&'static str, String, Value) =
        match target_norm.as_str() {
            "pr" | "purchase_requisition" => {
                enforce_tenant_write(principal, company, Some(&plant_id), Permission::WriteDraft)?;
                let seq = db.next_sequence("PR").map_err(map_erp_err_v2)?;
                let pr_id = format!("PR-{seq:06}");
                let pr_rec = PurchaseRequisitionRecord {
                    id: pr_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    item_id: part_id.clone(),
                    qty,
                    unit,
                    needed_date: due_date,
                    source_planned_order_id: Some(planned_order_id.to_string()),
                    preferred_vendor_id: preferred_vendor.clone(),
                    buyer: req.buyer.clone().or_else(|| Some(principal.actor.id.clone())),
                    status: PurchaseRequisitionStatus::Open,
                    converted_po_id: None,
                    item_category: "stock".to_string(),
                    description: None,
                    expense_account: None,
                    cost_center: None,
                    work_order_id: None,
                    estimated_unit_cost: None,
                    currency: None,
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &pr_rec)?;
                    Ok(())
                })
                .map_err(map_erp_err_v2)?;
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(plant_id.clone()),
                    &principal.actor.id,
                    "v2-mrp-convert",
                    "pr",
                    &pr_id,
                    "pr.created",
                    serde_json::to_value(&pr_rec).unwrap_or(Value::Null),
                );
                db.append(&[ev]).map_err(map_erp_err_v2)?;
                (
                    "purchase_requisition",
                    pr_id,
                    serde_json::to_value(&pr_rec).unwrap_or(Value::Null),
                )
            }
            "po" | "purchase_order" => {
                crate::v2::ops_routes::enforce_tenant_write_any(
                    principal,
                    company,
                    Some(&plant_id),
                    &[
                        Permission::EditPlanningParams,
                        Permission::ApprovePo,
                        Permission::ManageProcurementMaster,
                        Permission::Admin,
                    ],
                )?;
                let status_norm = req
                    .status
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                let can_issue_po = !principal.is_agent
                    && (principal.actor.has_permission(Permission::ApprovePo)
                        || principal.actor.has_permission(Permission::Admin))
                    && principal.actor.can_access_scope(company, Some(&plant_id));
                let want_issued = match (status_norm.as_deref(), req.issue_immediately) {
                    (Some("issued" | "approved"), Some(false)) => {
                        return Err(ApiV2Err::validation(
                            "status 'issued' conflicts with issue_immediately=false",
                        ));
                    }
                    (Some("draft"), Some(true)) => {
                        return Err(ApiV2Err::validation(
                            "status 'draft' conflicts with issue_immediately=true",
                        ));
                    }
                    (Some("issued" | "approved"), _) | (None, Some(true)) => true,
                    (Some("draft"), _) | (None, Some(false)) => false,
                    (Some(other), _) => {
                        return Err(ApiV2Err::validation(format!(
                            "unsupported purchase order status '{other}'; expected 'draft' or 'issued'"
                        )));
                    }
                    (None, None) => can_issue_po,
                };
                if want_issued && !can_issue_po {
                    return Err(ApiV2Err::forbidden(
                        "Buyer approval (ApprovePo permission) is required to issue a purchase order directly. Omit status or request status 'draft' to create a draft purchase order for buyer review.",
                    ));
                }

                crate::v2::ops_routes::check_item_mmsta_block_db(
                    db,
                    part_id.as_str(),
                    plant_id.as_str(),
                    "PO",
                )?;
                let vendor = preferred_vendor.unwrap_or_else(|| VendorId::new("V-DEFAULT"));
                let seq = db.next_sequence("PO").map_err(map_erp_err_v2)?;
                let po_id = format!("PO-{seq:06}");
                let desc = item_rec
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| part_id.as_str().to_string());
                let po_status = if want_issued {
                    PurchaseOrderStatus::Issued
                } else {
                    PurchaseOrderStatus::Draft
                };
                let po_rec = PurchaseOrderRecord {
                    id: po_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    vendor_id: vendor.clone(),
                    order_date: planning_date,
                    expected_date: Some(due_date),
                    currency: hydrated.currency,
                    is_subcontract,
                    parent_wo_id: None,
                    status: po_status,
                    lines: vec![PoLineRecord {
                        line_no: 1,
                        item_id: part_id.clone(),
                        description: desc.clone(),
                        unit_cost,
                        unit,
                        qty_ordered: qty,
                        qty_received: Decimal::ZERO,
                        require_mtr_cert: false,
                        item_category: "stock".to_string(),
                        expense_account: None,
                        cost_center: None,
                        vendor_promise_date: None,
                        work_order_id: None,
                        wbs_id: None,
                        required_date: None,
                        vendor_confirmed_date: None,
                    }],
                    landed_cost_charges: Vec::new(),
                    required_date: None,
                    vendor_confirmed_date: None,
                    vendor_ack_status: None,
                    carrier: None,
                    tracking_number: None,
                    expedite_notes: Vec::new(),
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &po_rec)?;
                    Ok(())
                })
                .map_err(map_erp_err_v2)?;

                let po_line = PoLine {
                    line_no: 1,
                    part_id: part_id.clone(),
                    description: desc,
                    ordered_qty: qty,
                    received_qty: Decimal::ZERO,
                    invoiced_qty: Decimal::ZERO,
                    unit,
                    unit_price: unit_cost,
                    weight_kg_per_unit: None,
                    wbs_id: seg_wbs_id.clone(),
                    expected_delivery: Some(due_date),
                };
                let mut po_agg = PurchaseOrder::draft(
                    po_id.clone(),
                    company.clone(),
                    plant_id.clone(),
                    vendor,
                    hydrated.currency,
                    hydrated.currency,
                    Decimal::ONE,
                    None,
                    vec![po_line],
                    &principal.actor,
                    db,
                    "v2-mrp-convert",
                )
                .map_err(map_erp_err_v2)?;
                if want_issued {
                    po_agg
                        .approve(&principal.actor, db, "v2-mrp-convert")
                        .map_err(map_erp_err_v2)?;
                }

                (
                    if is_subcontract {
                        "subcontract_purchase_order"
                    } else {
                        "purchase_order"
                    },
                    po_id,
                    serde_json::to_value(&po_rec).unwrap_or(Value::Null),
                )
            }
            "sto" | "stock_transfer_order" | "transfer" => {
                enforce_tenant_write(principal, company, Some(&plant_id), Permission::WriteDraft)?;
                let supplying_plant = req
                    .source_plant
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PlantId::new)
                    .or_else(|| match &order_kind {
                        PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                        _ => None,
                    })
                    .or_else(|| plant_settings.and_then(|s| s.source_plant.clone()))
                    .ok_or_else(|| {
                        ApiV2Err::validation(format!(
                            "STO conversion for '{planned_order_id}' requires source_plant (none configured on item or request)"
                        ))
                    })?;
                if supplying_plant == plant_id {
                    return Err(ApiV2Err::validation(format!(
                        "STO supplying_plant '{}' cannot equal receiving_plant '{}'",
                        supplying_plant.as_str(),
                        plant_id.as_str()
                    )));
                }
                let seq = db.next_sequence("STO").map_err(map_erp_err_v2)?;
                let sto_id = format!("STO-{seq:06}");
                let sto_payload = json!({
                    "sto_id": sto_id,
                    "company": company.as_str(),
                    "supplying_plant": supplying_plant.as_str(),
                    "receiving_plant": plant_id.as_str(),
                    "part_id": part_id.as_str(),
                    "qty_ordered": qty.to_string(),
                    "qty_in_transit": "0",
                    "qty_received": "0",
                    "unit": unit.code(),
                    "start_date": start_date.to_string(),
                    "due_date": due_date.to_string(),
                    "status": "open",
                    "segment": segment_str,
                    "source_planned_order_id": planned_order_id,
                });
                let ev = EventEnvelope::new(
                    company.clone(),
                    Some(plant_id.clone()),
                    &principal.actor.id,
                    "v2-mrp-convert",
                    "sto",
                    &sto_id,
                    "sto.created",
                    sto_payload.clone(),
                );
                let appended = db.append(&[ev]).map_err(map_erp_err_v2)?;
                let seq_num = appended.first().and_then(|e| e.seq).unwrap_or(0);
                let sto_row = StoRow {
                    sto_id: sto_id.clone(),
                    company: company.clone(),
                    supplying_plant: supplying_plant.as_str().to_string(),
                    receiving_plant: plant_id.as_str().to_string(),
                    part_id: part_id.as_str().to_string(),
                    qty_ordered_str: qty.normalize().to_string(),
                    qty_in_transit_str: "0".to_string(),
                    qty_received_str: "0".to_string(),
                    due_date: Some(due_date.to_string()),
                    status: "open".to_string(),
                    segment: segment_str.clone(),
                    payload_json: serde_json::to_string(&sto_payload)
                        .unwrap_or_else(|_| "{}".to_string()),
                    updated_seq: seq_num,
                    updated_at: Utc::now().to_rfc3339(),
                };
                db.upsert_sto(&sto_row).map_err(map_erp_err_v2)?;
                (
                    "stock_transfer_order",
                    sto_id,
                    serde_json::to_value(&sto_row).unwrap_or(sto_payload),
                )
            }
            "wo" | "work_order" => {
                enforce_tenant_write(
                    principal,
                    company,
                    Some(&plant_id),
                    Permission::ReleaseProduction,
                )?;
                crate::v2::ops_routes::check_item_mmsta_block_db(
                    db,
                    part_id.as_str(),
                    plant_id.as_str(),
                    "WO",
                )?;
                let seq = db.next_sequence("WO").map_err(map_erp_err_v2)?;
                let wo_id = format!("WO-{seq:06}");

                // Resolve REAL RoutingRecord from MasterStore first (never hardcode default WC when real ones exist!).
                let matched_routing = req
                    .routing_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|rid| hydrated.master_routings.iter().find(|r| r.id == rid))
                    .or_else(|| {
                        hydrated
                            .master_routings
                            .iter()
                            .find(|r| r.item_id == part_id && r.plant_id == plant_id && !r.ops.is_empty())
                    })
                    .or_else(|| {
                        hydrated
                            .master_routings
                            .iter()
                            .find(|r| r.item_id == part_id && !r.ops.is_empty())
                    });

                let matched_bom = hydrated
                    .active_boms
                    .get(&(part_id.clone(), plant_id.clone()))
                    .and_then(|list| {
                        list.iter()
                            .find(|b| {
                                b.valid_from.is_none_or(|vf| start_date >= vf)
                                    && b.valid_to.is_none_or(|vt| start_date <= vt)
                            })
                            .or_else(|| list.first())
                    });

                let revision = matched_bom
                    .map(|b| b.revision.clone())
                    .or_else(|| matched_routing.map(|r| r.revision.clone()))
                    .unwrap_or_else(|| Revision::new("A"));
                let routing_id_str = matched_routing
                    .map(|r| r.id.clone())
                    .or_else(|| req.routing_id.clone())
                    .unwrap_or_else(|| format!("RT-{}", part_id.as_str()));

                let wo_components = build_wo_components_from_active_bom(
                    hydrated,
                    matched_bom,
                    &plant_id,
                    qty,
                    start_date,
                );
                let wo_rec = WorkOrderRecord {
                    id: wo_id.clone(),
                    company: company.clone(),
                    plant_id: plant_id.clone(),
                    item_id: part_id.clone(),
                    revision: revision.clone(),
                    qty_ordered: qty,
                    qty_completed: Decimal::ZERO,
                    qty_scrapped: Decimal::ZERO,
                    qty_remake: Decimal::ZERO,
                    sales_order_id: seg_so_id.clone(),
                    wbs_id: seg_wbs_id.clone(),
                    bom_id: matched_bom.map(|b| b.id.clone()),
                    routing_id: Some(routing_id_str.clone()),
                    start_date,
                    due_date,
                    status: MasterWorkOrderStatus::Released,
                    cad_commit: None,
                    quoted_total: None,
                    actual_material_cost: Decimal::ZERO,
                    actual_labor_cost: Decimal::ZERO,
                    actual_overhead_cost: Decimal::ZERO,
                    actual_outside_cost: Decimal::ZERO,
                    actual_scrap_cost: Decimal::ZERO,
                    priority: "normal".to_string(),
                    is_rush: false,
                    components: wo_components,
                };
                db.with_writer_tx(|tx| {
                    MasterStore::create(tx, &wo_rec)?;
                    Ok(())
                })
                .map_err(map_erp_err_v2)?;

                let plant_cal = hydrated
                    .mrp_v2
                    .plant_calendars
                    .get(&plant_id)
                    .cloned()
                    .unwrap_or_else(|| hydrated.mrp_v2.calendar.clone());

                let mut ops = OpsEngine::new("v2-mrp-convert");
                let mut registered_wcs: BTreeSet<String> = BTreeSet::new();
                for wc in &hydrated.master_wcs {
                    let cal = hydrated
                        .mrp_v2
                        .plant_calendars
                        .get(&wc.plant_id)
                        .cloned()
                        .unwrap_or_else(|| plant_cal.clone());
                    let (ops_wc, ext) = master_wc_to_ops(wc, hydrated.currency, cal);
                    registered_wcs.insert(wc.id.clone());
                    let _ = ops.register_work_center(ops_wc);
                    let _ = ops.register_work_center_extensions(&wc.id, ext);
                }

                let rt_id = RoutingId::new(&routing_id_str);
                if let Some(real_rt) = matched_routing {
                    for op in &real_rt.ops {
                        if registered_wcs.insert(op.work_center_id.clone()) {
                            let _ = ops.register_work_center(WorkCenter {
                                id: WorkCenterId::new(&op.work_center_id),
                                plant: plant_id.clone(),
                                name: op.work_center_id.clone(),
                                kind: WorkCenterKind::Cnc,
                                daily_capacity_minutes: 480,
                                labor_rate_per_hr: Decimal::from(65),
                                machine_rate_per_hr: Decimal::from(45),
                                currency: hydrated.currency,
                                cost_center: None,
                                calendar: plant_cal.clone(),
                            });
                        }
                    }
                    let ops_routing = master_routing_to_ops(real_rt);
                    let _ = ops.register_routing(ops_routing);
                    for op in &real_rt.ops {
                        if op.is_outside_process {
                            let sub = SubcontractOperation {
                                is_outside_process: true,
                                subcontract_vendor_id: op
                                    .subcontract_vendor_id
                                    .as_ref()
                                    .map(|v| v.as_str().to_string()),
                                outside_min_lot_charge: op
                                    .outside_min_lot_charge
                                    .unwrap_or(Decimal::ZERO),
                                outside_per_unit_charge: op
                                    .outside_per_unit_charge
                                    .unwrap_or(Decimal::ZERO),
                                process_spec: Some(op.name.clone()),
                                lead_time_days: 5,
                            };
                            let _ = ops.register_subcontract_operation(&rt_id, op.op_seq, sub);
                        }
                    }
                } else {
                    // Fallback ONLY when no RoutingRecord exists: still prefer a real WC at this plant!
                    let fallback_wc_id = hydrated
                        .master_wcs
                        .iter()
                        .find(|w| w.plant_id == plant_id)
                        .map(|w| WorkCenterId::new(&w.id))
                        .unwrap_or_else(|| {
                            let id = WorkCenterId::new(format!("WC-{}-DEFAULT", plant_id.as_str()));
                            let _ = ops.register_work_center(WorkCenter {
                                id: id.clone(),
                                plant: plant_id.clone(),
                                name: "Default Shop Work Center".to_string(),
                                kind: WorkCenterKind::Assembly,
                                daily_capacity_minutes: 480,
                                labor_rate_per_hr: Decimal::from(65),
                                machine_rate_per_hr: Decimal::from(45),
                                currency: hydrated.currency,
                                cost_center: None,
                                calendar: plant_cal.clone(),
                            });
                            id
                        });
                    let _ = ops.register_routing(Routing {
                        id: rt_id.clone(),
                        part_id: part_id.clone(),
                        revision: revision.clone(),
                        plant: plant_id.clone(),
                        operations: vec![RoutingOperation {
                            seq: 10,
                            work_center_id: fallback_wc_id,
                            description: format!("Produce {}", part_id.as_str()),
                            setup_minutes: Decimal::from(15),
                            run_minutes_per_unit: Decimal::from(10),
                            queue_minutes: Decimal::ZERO,
                            linked_plate_or_guide: None,
                        }],
                    });
                }

                // Build exact BOM component reservations with scrap + phantom blow-through!
                let reservations =
                    explode_wo_component_reservations(hydrated, &part_id, &plant_id, qty, start_date);

                let wo_outcome = ops
                    .create_work_order(
                        db,
                        &principal.actor,
                        CreateWorkOrderInput {
                            id: WorkOrderId::new(&wo_id),
                            company: company.clone(),
                            plant: plant_id.clone(),
                            part_id: part_id.clone(),
                            revision,
                            planned_qty: Qty::new(qty, unit),
                            routing_id: rt_id,
                            wbs_id: seg_wbs_id,
                            currency: hydrated.currency,
                            functional_currency: hydrated.currency,
                            fx_rate: Decimal::ONE,
                            standard_unit_cost: (unit_cost > Decimal::ZERO).then_some(unit_cost),
                            planned_start: start_date,
                            planned_due: due_date,
                            git_commit: None,
                            reservations,
                        },
                    )
                    .map_err(map_erp_err_v2)?;
                let _ = ops.release_work_order(
                    db,
                    &principal.actor,
                    &wo_outcome.order.id,
                    planning_date,
                );

                (
                    "work_order",
                    wo_id,
                    serde_json::to_value(&wo_rec).unwrap_or(Value::Null),
                )
            }
            other => {
                return Err(ApiV2Err::validation(format!(
                    "unsupported planned order conversion target '{other}'; expected 'pr', 'po', 'wo', or 'sto'"
                )));
            }
        };

    // Mark/upsert the PlannedOrderRecord as Converted in MasterStore.
    let updated_plo = PlannedOrderRecord {
        id: planned_order_id.to_string(),
        company: company.clone(),
        plant_id,
        part_id,
        segment: segment_str,
        kind: match order_kind {
            PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
            PlannedOrderKind::Buy => {
                if is_subcontract {
                    MasterPlannedOrderKind::Subcontract
                } else {
                    MasterPlannedOrderKind::Buy
                }
            }
            PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
        },
        qty,
        start_date,
        due_date,
        firmed: true,
        root_pegging_ref,
        source_plant: match order_kind {
            PlannedOrderKind::Transfer { source_plant } => Some(source_plant),
            _ => None,
        },
        status: PlannedOrderStatus::Converted,
        converted_ref: Some(converted_id.clone()),
    };
    db.with_writer_tx(|tx| {
        if let Some(stored) = existing_master {
            MasterStore::update(tx, &updated_plo, stored.version)?;
        } else {
            MasterStore::create(tx, &updated_plo)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    Ok(ConvertedOrderOutcome {
        planned_order_id: planned_order_id.to_string(),
        converted_kind,
        converted_id,
        planned_order: updated_plo,
        document: created_doc,
    })
}

/// `POST /api/v2/tenants/{tenant}/mrp/planned-orders/{id}/convert`
///
/// Converts a planned order (stored in `MasterStore` OR computed live from `run_mrp_v2`) into
/// a live `PurchaseRequisition`, `PurchaseOrder` (including `SOBSL=30` subcontract PO),
/// `StockTransferOrder` (`SOBSL=40`), or `WorkOrder` (using real MasterStore Work Centers &
/// Routings, revision, scrap, and phantom blow-through).
pub async fn post_convert_planned_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, planned_order_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent || !principal.actor.has_permission(Permission::WriteDraft) {
        return Err(ApiV2Err::forbidden(
            "Converting planned orders requires a human user with planning or procurement permissions",
        ));
    }
    let req: ConvertPlannedOrderRequest = if body.is_empty() {
        ConvertPlannedOrderRequest::default()
    } else {
        parse_json_body(&body)?
    };

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(&db, &company, req.plant.as_deref(), planning_date, None)?;
    let live_out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;

    let outcome = convert_single_planned_order(
        &db,
        &principal,
        &hydrated,
        &live_out,
        &planned_order_id,
        planning_date,
        &req,
    )?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.planned_order_converted",
            "company": company.as_str(),
            "planned_order_id": outcome.planned_order_id,
            "target_kind": outcome.converted_kind,
            "target_id": outcome.converted_id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "planned_order_id": outcome.planned_order_id,
        "converted_kind": outcome.converted_kind,
        "converted_id": outcome.converted_id,
        "planned_order": outcome.planned_order,
        "document": outcome.document,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/planned-orders/{id}/firm`
pub async fn post_firm_planned_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, planned_order_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FirmPlannedOrderRequest = if body.is_empty() {
        FirmPlannedOrderRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;

    let existing = db
        .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, &planned_order_id))
        .map_err(map_erp_err_v2)?;
    if let Some(ref stored) = existing
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(ApiV2Err::conflict(format!(
            "planned order '{planned_order_id}' has already been converted"
        )));
    }

    let mut record = if let Some(ref stored) = existing {
        stored.data.clone()
    } else {
        let hydrated =
            hydrate_live_tenant_mrp(&db, &company, req.plant.as_deref(), planning_date, None)?;
        let live_out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
        let plo = live_out
            .planned_orders
            .iter()
            .find(|p| p.id == planned_order_id)
            .ok_or_else(|| {
                ApiV2Err::not_found(format!(
                    "planned order '{planned_order_id}' not found in MasterStore or live MRP output"
                ))
            })?;
        let is_sub = live_out
            .subcontract_orders
            .iter()
            .any(|s| s.planned_order_id == plo.id);
        PlannedOrderRecord {
            id: plo.id.clone(),
            company: company.clone(),
            plant_id: plo.plant.clone(),
            part_id: plo.part_id.clone(),
            segment: live_out.order_segments.get(&plo.id).map(|s| s.to_string()),
            kind: match plo.kind {
                PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                PlannedOrderKind::Buy => {
                    if is_sub {
                        MasterPlannedOrderKind::Subcontract
                    } else {
                        MasterPlannedOrderKind::Buy
                    }
                }
            },
            qty: plo.qty,
            start_date: plo.start_date,
            due_date: plo.due_date,
            firmed: true,
            root_pegging_ref: live_out
                .pegging_for_order(&plo.id)
                .first()
                .map(|l| l.root_demand_id.clone()),
            source_plant: match &plo.kind {
                PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                _ => None,
            },
            status: PlannedOrderStatus::Firmed,
            converted_ref: None,
        }
    };

    enforce_tenant_write(
        &principal,
        &company,
        Some(&record.plant_id),
        Permission::WriteDraft,
    )?;

    if let Some(s) = parse_opt_date(req.start_date.as_deref(), "start_date")? {
        record.start_date = s;
    }
    if let Some(d) = parse_opt_date(req.due_date.as_deref(), "due_date")? {
        record.due_date = d;
    }
    if let Some(ref qv) = req.qty {
        let q = parse_decimal_input(qv, "qty")?;
        if q <= Decimal::ZERO {
            return Err(ApiV2Err::validation("qty must be positive"));
        }
        record.qty = q;
    }
    record.firmed = true;
    record.status = PlannedOrderStatus::Firmed;

    db.with_writer_tx(|tx| {
        if let Some(stored) = existing {
            MasterStore::update(tx, &record, stored.version)?;
        } else {
            MasterStore::create(tx, &record)?;
        }
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(record.plant_id.clone()),
        &principal.actor.id,
        "v2-mrp-firm",
        "planned_order",
        &record.id,
        "mrp.planned_order_firmed",
        serde_json::to_value(&record).unwrap_or(Value::Null),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.planned_order_firmed",
            "company": company.as_str(),
            "planned_order_id": record.id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "planned_order": record }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/planned-orders/{id}/unfirm`
pub async fn post_unfirm_planned_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, planned_order_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: FirmPlannedOrderRequest = if body.is_empty() {
        FirmPlannedOrderRequest::default()
    } else {
        parse_json_body(&body)?
    };
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;

    let stored = db
        .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, &planned_order_id))
        .map_err(map_erp_err_v2)?
        .ok_or_else(|| {
            ApiV2Err::not_found(format!(
                "planned order '{planned_order_id}' not found in MasterStore"
            ))
        })?;
    if stored.data.status == PlannedOrderStatus::Converted {
        return Err(ApiV2Err::conflict(format!(
            "planned order '{planned_order_id}' has already been converted"
        )));
    }
    enforce_tenant_write(
        &principal,
        &company,
        Some(&stored.data.plant_id),
        Permission::WriteDraft,
    )?;

    let mut updated = stored.data;
    updated.firmed = false;
    updated.status = PlannedOrderStatus::Planned;

    db.with_writer_tx(|tx| {
        MasterStore::update(tx, &updated, stored.version)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(updated.plant_id.clone()),
        &principal.actor.id,
        "v2-mrp-unfirm",
        "planned_order",
        &updated.id,
        "mrp.planned_order_unfirmed",
        serde_json::to_value(&updated).unwrap_or(Value::Null),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.planned_order_unfirmed",
            "company": company.as_str(),
            "planned_order_id": updated.id,
            "actor": principal.actor.id,
        }),
    );

    ok_v2(json!({ "planned_order": updated }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/planned-orders/{id}/split`
pub async fn post_split_planned_order(
    State(state): State<Arc<V2State>>,
    AxumPath((tenant, planned_order_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    let req: SplitPlannedOrderRequest = parse_json_body(&body)?;
    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let split_qty = parse_decimal_input(&req.split_qty, "split_qty")?;
    if split_qty <= Decimal::ZERO {
        return Err(ApiV2Err::validation("split_qty must be strictly positive"));
    }

    let existing = db
        .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, &planned_order_id))
        .map_err(map_erp_err_v2)?;
    if let Some(ref stored) = existing
        && stored.data.status == PlannedOrderStatus::Converted
    {
        return Err(ApiV2Err::conflict(format!(
            "planned order '{planned_order_id}' has already been converted"
        )));
    }

    let base_rec = if let Some(ref stored) = existing {
        stored.data.clone()
    } else {
        let hydrated =
            hydrate_live_tenant_mrp(&db, &company, req.plant.as_deref(), planning_date, None)?;
        let live_out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;
        let plo = live_out
            .planned_orders
            .iter()
            .find(|p| p.id == planned_order_id)
            .ok_or_else(|| {
                ApiV2Err::not_found(format!(
                    "planned order '{planned_order_id}' not found in MasterStore or live MRP output"
                ))
            })?;
        let is_sub = live_out
            .subcontract_orders
            .iter()
            .any(|s| s.planned_order_id == plo.id);
        PlannedOrderRecord {
            id: plo.id.clone(),
            company: company.clone(),
            plant_id: plo.plant.clone(),
            part_id: plo.part_id.clone(),
            segment: live_out.order_segments.get(&plo.id).map(|s| s.to_string()),
            kind: match plo.kind {
                PlannedOrderKind::Make => MasterPlannedOrderKind::Make,
                PlannedOrderKind::Transfer { .. } => MasterPlannedOrderKind::Transfer,
                PlannedOrderKind::Buy => {
                    if is_sub {
                        MasterPlannedOrderKind::Subcontract
                    } else {
                        MasterPlannedOrderKind::Buy
                    }
                }
            },
            qty: plo.qty,
            start_date: plo.start_date,
            due_date: plo.due_date,
            firmed: true,
            root_pegging_ref: live_out
                .pegging_for_order(&plo.id)
                .first()
                .map(|l| l.root_demand_id.clone()),
            source_plant: match &plo.kind {
                PlannedOrderKind::Transfer { source_plant } => Some(source_plant.clone()),
                _ => None,
            },
            status: PlannedOrderStatus::Firmed,
            converted_ref: None,
        }
    };

    enforce_tenant_write(
        &principal,
        &company,
        Some(&base_rec.plant_id),
        Permission::WriteDraft,
    )?;

    if split_qty >= base_rec.qty {
        return Err(ApiV2Err::validation(format!(
            "split_qty ({split_qty}) must be strictly less than original planned order qty ({})",
            base_rec.qty
        )));
    }

    let first_qty = (base_rec.qty - split_qty).normalize();
    let second_due = parse_opt_date(req.second_due_date.as_deref(), "second_due_date")?
        .unwrap_or(base_rec.due_date);
    let span = (base_rec.due_date - base_rec.start_date).num_days().max(0);
    let second_start = second_due - Duration::days(span);

    let seq = db.next_sequence("PLO-SPLIT").map_err(map_erp_err_v2)?;
    let split_id = format!("{}-S{seq:02}", base_rec.id);

    let mut first_plo = base_rec.clone();
    first_plo.qty = first_qty;
    first_plo.firmed = true;
    first_plo.status = PlannedOrderStatus::Firmed;

    let mut second_plo = base_rec;
    second_plo.id = split_id.clone();
    second_plo.qty = split_qty.normalize();
    second_plo.start_date = second_start;
    second_plo.due_date = second_due;
    second_plo.firmed = true;
    second_plo.status = PlannedOrderStatus::Firmed;
    second_plo.converted_ref = None;

    db.with_writer_tx(|tx| {
        if let Some(stored) = existing {
            MasterStore::update(tx, &first_plo, stored.version)?;
        } else {
            MasterStore::create(tx, &first_plo)?;
        }
        MasterStore::create(tx, &second_plo)?;
        Ok(())
    })
    .map_err(map_erp_err_v2)?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(first_plo.plant_id.clone()),
        &principal.actor.id,
        "v2-mrp-split",
        "planned_order",
        &first_plo.id,
        "mrp.planned_order_split",
        json!({
            "original_planned_order": first_plo,
            "split_planned_order": second_plo,
        }),
    );
    db.append(&[ev]).map_err(map_erp_err_v2)?;

    state.publish_tenant_event(
        &tenant,
        json!({
            "kind": "mrp.planned_order_split",
            "company": company.as_str(),
            "original_planned_order_id": first_plo.id,
            "split_planned_order_id": second_plo.id,
            "actor": principal.actor.id,
        }),
    );

    created_v2(json!({
        "original_planned_order": first_plo,
        "split_planned_order": second_plo,
    }))
}

/// `POST /api/v2/tenants/{tenant}/mrp/planned-orders/batch-convert` (`MD14` / `CO41`)
pub async fn post_batch_convert_planned_orders(
    State(state): State<Arc<V2State>>,
    AxumPath(tenant): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiV2Result {
    let principal = authenticate_for_tenant(&state, &headers, &tenant)?;
    if principal.is_agent || !principal.actor.has_permission(Permission::WriteDraft) {
        return Err(ApiV2Err::forbidden(
            "Converting planned orders requires a human user with planning or procurement permissions",
        ));
    }
    let req: BatchConvertPlannedOrdersRequest = parse_json_body(&body)?;
    if req.conversions.is_empty() {
        return Err(ApiV2Err::validation(
            "batch-convert requires at least one conversion item",
        ));
    }

    let db = state
        .open_tenant_for_master(&tenant)
        .map_err(map_erp_err_v2)?;
    let company = resolve_company_code(&db, &principal, req.company.as_deref())?;
    let planning_date = parse_planning_date(req.planning_date.as_deref())?;
    let hydrated =
        hydrate_live_tenant_mrp(&db, &company, req.plant.as_deref(), planning_date, None)?;
    let live_out = run_mrp_v2(&hydrated.mrp_v2).map_err(map_erp_err_v2)?;

    let mut converted: Vec<Value> = Vec::with_capacity(req.conversions.len());
    let mut errors: Vec<Value> = Vec::new();
    let mut first_forbidden: Option<ApiV2Err> = None;

    for item in &req.conversions {
        let single_req = ConvertPlannedOrderRequest {
            company: req.company.clone(),
            plant: req.plant.clone(),
            planning_date: req.planning_date.clone(),
            target: item.target.clone(),
            is_subcontract: item.is_subcontract,
            status: item.status.clone(),
            issue_immediately: item.issue_immediately,
            vendor_id: item.vendor_id.clone(),
            source_plant: item.source_plant.clone(),
            buyer: item.buyer.clone(),
            routing_id: item.routing_id.clone(),
            part_id: None,
            qty: None,
            start_date: None,
            due_date: None,
        };
        match convert_single_planned_order(
            &db,
            &principal,
            &hydrated,
            &live_out,
            item.planned_order_id.trim(),
            planning_date,
            &single_req,
        ) {
            Ok(outcome) => {
                converted.push(json!({
                    "planned_order_id": outcome.planned_order_id,
                    "converted_kind": outcome.converted_kind,
                    "converted_id": outcome.converted_id,
                    "planned_order": outcome.planned_order,
                    "document": outcome.document,
                }));
            }
            Err(err) => {
                if err.status == axum::http::StatusCode::FORBIDDEN && first_forbidden.is_none() {
                    first_forbidden = Some(err);
                    continue;
                }
                errors.push(json!({
                    "planned_order_id": item.planned_order_id,
                    "code": err.code,
                    "message": err.message,
                }));
            }
        }
    }

    if converted.is_empty()
        && let Some(forb) = first_forbidden
    {
        return Err(forb);
    }

    if !converted.is_empty() {
        state.publish_tenant_event(
            &tenant,
            json!({
                "kind": "mrp.planned_orders_batch_converted",
                "company": company.as_str(),
                "converted_count": converted.len(),
                "failed_count": errors.len(),
                "actor": principal.actor.id,
            }),
        );
    }

    created_v2(json!({
        "company": company.as_str(),
        "converted_count": converted.len(),
        "failed_count": errors.len(),
        "converted": converted,
        "errors": errors,
    }))
}

/// Extension router hook merged in `v2/mod.rs` exposing all pinned Section 5 MRP II & CM25 routes.
pub fn extra_router() -> Router<Arc<V2State>> {
    Router::new()
        .route("/tenants/{tenant}/mrp/md04/{part_id}", get(get_mrp_md04_for_part))
        .route("/tenants/{tenant}/mrp/run", post(post_mrp_run))
        .route("/tenants/{tenant}/mrp/pegging/{doc_id}", get(get_mrp_pegging))
        .route(
            "/tenants/{tenant}/mrp/exceptions/triage",
            get(get_mrp_exception_triage).post(post_mrp_exception_triage),
        )
        .route(
            "/tenants/{tenant}/mrp/exceptions/execute",
            post(post_mrp_exception_execute),
        )
        .route("/tenants/{tenant}/mrp/cm25", get(get_mrp_cm25))
        .route(
            "/tenants/{tenant}/mrp/cm25/dispatch",
            post(post_mrp_cm25_dispatch),
        )
        .route(
            "/tenants/{tenant}/mrp/planned-orders/{id}/firm",
            post(post_firm_planned_order),
        )
        .route(
            "/tenants/{tenant}/mrp/planned-orders/{id}/unfirm",
            post(post_unfirm_planned_order),
        )
        .route(
            "/tenants/{tenant}/mrp/planned-orders/{id}/split",
            post(post_split_planned_order),
        )
        .route(
            "/tenants/{tenant}/mrp/planned-orders/batch-convert",
            post(post_batch_convert_planned_orders),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request, StatusCode, header};
    use bomcad_erp_core::CustomerId;
    use bomcad_master::{BomLineRecord, RoutingOpRecord, SalesOrderLineRecord};
    use tower::ServiceExt;

    use crate::v2::v2_router;

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        auth: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", auth);
        let req_body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(v).expect("serialize JSON"))
            }
            None => Body::empty(),
        };
        let resp = app
            .clone()
            .oneshot(builder.body(req_body).expect("req"))
            .await
            .expect("oneshot");
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("bytes");
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "invalid JSON ({status}): {e}: {}",
                String::from_utf8_lossy(&bytes)
            )
        });
        (status, parsed)
    }

    #[tokio::test]
    async fn mrp_ii_hydration_pr_non_duplication_sto_cm25_pegging_triage_and_what_if() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &auth,
            Some(&json!({
                "slug": "prairie-mrp",
                "legal_name": "Prairie Valve Mfg",
                "company_code": "PV01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state
            .open_tenant_for_master("prairie-mrp")
            .expect("open tenant db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 12).unwrap();

        db.with_writer_tx(|tx| {
            // Two plants: US-01 (primary mfg) and US-02 (distribution receiving via SOBSL=40 STO).
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("US-02"),
                    company: CompanyCode::new("PV01"),
                    name: "Midwest Hub".into(),
                    address: Default::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            // Work Centers with alternate_wc_id for CM25 finite leveling.
            MasterStore::create(
                tx,
                &WorkCenterRecord {
                    id: "WC-MILL-1".into(),
                    company: CompanyCode::new("PV01"),
                    plant_id: PlantId::new("US-01"),
                    code: "MILL1".into(),
                    name: "CNC Mill 1".into(),
                    daily_capacity_minutes: 480,
                    shifts_per_day: 1,
                    machine_count: 1,
                    labor_rate_per_hr: Decimal::from(75),
                    setup_rate_per_hr: Some(Decimal::from(95)),
                    machine_overhead_rate_per_hr: Decimal::from(55),
                    alternate_wc_id: Some("WC-MILL-2".into()),
                    equipment_ids: vec!["EQ-MILL-1".into()],
                },
            )?;
            MasterStore::create(
                tx,
                &WorkCenterRecord {
                    id: "WC-MILL-2".into(),
                    company: CompanyCode::new("PV01"),
                    plant_id: PlantId::new("US-01"),
                    code: "MILL2".into(),
                    name: "CNC Mill 2 (Backup)".into(),
                    daily_capacity_minutes: 480,
                    shifts_per_day: 1,
                    machine_count: 1,
                    labor_rate_per_hr: Decimal::from(75),
                    setup_rate_per_hr: Some(Decimal::from(95)),
                    machine_overhead_rate_per_hr: Decimal::from(55),
                    alternate_wc_id: None,
                    equipment_ids: vec![],
                },
            )?;

            // Valve assembly (Make at US-01 with 0.5% scrap -> MUST NOT become 50% scrap!; Transfer at US-02).
            let mut valve_mrp = BTreeMap::new();
            valve_mrp.insert(
                "US-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "M01".into(),
                    lead_time_days: 2,
                    assembly_scrap_pct: "0.5".parse().unwrap(),
                    ..Default::default()
                },
            );
            valve_mrp.insert(
                "US-02".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "M02".into(),
                    lead_time_days: 2,
                    special_procurement: SpecialProcurement::StoTransfer40,
                    source_plant: Some(PlantId::new("US-01")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("VALVE-100"),
                    company: CompanyCode::new("PV01"),
                    sku: "VALVE-100".into(),
                    name: "High-Pressure Valve".into(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(250),
                    default_sell_price: Decimal::from(500),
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
                    plant_mrp: valve_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;

            // Bought body component with BSTRF rounding = 5 and VB reorder_point != safety_stock.
            let mut body_mrp = BTreeMap::new();
            body_mrp.insert(
                "US-01".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    mrp_controller: "B01".into(),
                    lead_time_days: 3,
                    rounding_value: Some(Decimal::from(5)),
                    preferred_vendor_id: Some(VendorId::new("V-FOUNDRY")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("BODY-RAW"),
                    company: CompanyCode::new("PV01"),
                    sku: "BODY-RAW".into(),
                    name: "Valve Body Casting".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(80),
                    default_sell_price: Decimal::ZERO,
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
                    plant_mrp: body_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: None,
                },
            )?;

            // Two alternate BOMs (01 and 02): ONLY primary alt_bom "01" must explode!
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-VALVE-01".into(),
                    company: CompanyCode::new("PV01"),
                    plant_id: PlantId::new("US-01"),
                    parent_item_id: PartId::new("VALVE-100"),
                    revision: Revision::new("C"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![BomLineRecord {
                        component_item_id: PartId::new("BODY-RAW"),
                        qty_per: Decimal::ONE,
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(10),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    }],
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-VALVE-02".into(),
                    company: CompanyCode::new("PV01"),
                    plant_id: PlantId::new("US-01"),
                    parent_item_id: PartId::new("VALVE-100"),
                    revision: Revision::new("C"),
                    alt_bom: "02".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![BomLineRecord {
                        component_item_id: PartId::new("BODY-RAW"),
                        qty_per: Decimal::from(99),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: None,
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    }],
                },
            )?;

            MasterStore::create(
                tx,
                &RoutingRecord {
                    id: "RT-VALVE-100".into(),
                    company: CompanyCode::new("PV01"),
                    plant_id: PlantId::new("US-01"),
                    item_id: PartId::new("VALVE-100"),
                    revision: Revision::new("C"),
                    ops: vec![RoutingOpRecord {
                        op_seq: 10,
                        name: "CNC Body Machining".into(),
                        work_center_id: "WC-MILL-1".into(),
                        setup_minutes: Decimal::from(30),
                        run_minutes_per_unit: Decimal::from(45),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        inspection_plan_id: None,
                    }],
                },
            )?;

            // Customer demand at US-02 triggers STO -> Make at US-01 -> Buy BODY-RAW!
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-PV-01".into(),
                    company: CompanyCode::new("PV01"),
                    plant_id: PlantId::new("US-02"),
                    customer_id: CustomerId::new("CUST-PV"),
                    customer_po: None,
                    order_date: d_plan,
                    requested_date: Some(d_due),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: SalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 1,
                        item_id: PartId::new("VALVE-100"),
                        description: "Valve".into(),
                        qty_ordered: Decimal::from(10),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(500),
                        requested_date: Some(d_due),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed prairie mrp");

        // 1. POST /mrp/run -> verify alt_bom "02" (99x) was NOT exploded, and 0.5% scrap != 50%!
        let (st_run, run_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-mrp/mrp/run",
            &auth,
            Some(&json!({
                "company": "PV01",
                "mode": "regenerative",
                "planning_date": "2026-06-01"
            })),
        )
        .await;
        assert_eq!(st_run, StatusCode::OK, "{run_res}");
        let plos = run_res["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("planned orders");
        let body_plo = plos
            .iter()
            .find(|p| p["part_id"] == "BODY-RAW")
            .expect("BODY-RAW buy planned order");
        // 10 * 1.005 (0.5% scrap) = 10.05 -> rounded up to BSTRF=5 -> 15 (NOT 990 from alt_bom 02, NOT 15+ from 50% scrap!)
        assert_eq!(body_plo["qty"], "15", "{body_plo}");
        let body_plo_id = body_plo["id"].as_str().unwrap().to_string();

        let sto_plo = plos
            .iter()
            .find(|p| p["part_id"] == "VALVE-100" && p["plant"] == "US-02")
            .expect("VALVE-100 transfer planned order");
        let sto_plo_id = sto_plo["id"].as_str().unwrap().to_string();

        let make_plo = plos
            .iter()
            .find(|p| p["part_id"] == "VALVE-100" && p["plant"] == "US-01")
            .expect("VALVE-100 make planned order");
        let make_plo_id = make_plo["id"].as_str().unwrap().to_string();

        // 2. GET /mrp/pegging/{body_plo_id} -> traces all the way up to SO-PV-01-L1!
        let (st_peg, peg_res) = send_json(
            &app,
            Method::GET,
            &format!("/api/v2/tenants/prairie-mrp/mrp/pegging/{body_plo_id}?company=PV01&planning_date=2026-06-01"),
            &auth,
            None,
        )
        .await;
        assert_eq!(st_peg, StatusCode::OK, "{peg_res}");
        let roots = peg_res["data"]["root_demands"].as_array().unwrap();
        assert!(!roots.is_empty(), "pegging must trace to root SO: {peg_res}");
        assert_eq!(roots[0]["root_demand_id"], "SO-PV-01-L1");

        // 3. Convert BODY-RAW Buy PLO -> PR, then verify next MD04 does NOT regenerate a duplicate BODY-RAW PLO!
        let (st_pr, pr_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/prairie-mrp/mrp/planned-orders/{body_plo_id}/convert"),
            &auth,
            Some(&json!({ "company": "PV01", "planning_date": "2026-06-01", "target": "pr" })),
        )
        .await;
        assert_eq!(st_pr, StatusCode::CREATED, "{pr_res}");
        assert_eq!(pr_res["data"]["converted_kind"], "purchase_requisition");

        let (st_md04, md04_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/prairie-mrp/mrp/md04?company=PV01&planning_date=2026-06-01&part_id=BODY-RAW",
            &auth,
            None,
        )
        .await;
        assert_eq!(st_md04, StatusCode::OK, "{md04_res}");
        let body_plos_after = md04_res["data"]["mrp"]["planned_orders"]
            .as_array()
            .unwrap();
        assert!(
            body_plos_after.is_empty(),
            "converting PLO to PR must NOT regenerate a duplicate planned order: {md04_res}"
        );

        // 4. Convert Transfer PLO -> STO (persisted in `proj_stos`, NEVER 422!)
        let (st_sto, sto_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/prairie-mrp/mrp/planned-orders/{sto_plo_id}/convert"),
            &auth,
            Some(&json!({ "company": "PV01", "planning_date": "2026-06-01", "target": "sto" })),
        )
        .await;
        assert_eq!(st_sto, StatusCode::CREATED, "{sto_res}");
        assert_eq!(sto_res["data"]["converted_kind"], "stock_transfer_order");

        // 5. Convert Make PLO -> WO using REAL Routing & Revision "C"!
        let (st_wo, wo_res) = send_json(
            &app,
            Method::POST,
            &format!("/api/v2/tenants/prairie-mrp/mrp/planned-orders/{make_plo_id}/convert"),
            &auth,
            Some(&json!({ "company": "PV01", "planning_date": "2026-06-01", "target": "wo" })),
        )
        .await;
        assert_eq!(st_wo, StatusCode::CREATED, "{wo_res}");
        assert_eq!(wo_res["data"]["document"]["revision"], "C");
        assert_eq!(wo_res["data"]["document"]["routing_id"], "RT-VALVE-100");
        let wo_id = wo_res["data"]["converted_id"].as_str().unwrap().to_string();

        // 6. GET /mrp/cm25 & POST /mrp/cm25/dispatch onto alternate WC-MILL-2!
        let (st_cm25, cm25_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/prairie-mrp/mrp/cm25?company=PV01&plant=US-01&planning_date=2026-06-01",
            &auth,
            None,
        )
        .await;
        assert_eq!(st_cm25, StatusCode::OK, "{cm25_res}");
        assert!(!cm25_res["data"]["scheduled_operations"].as_array().unwrap().is_empty());

        let (st_disp, disp_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-mrp/mrp/cm25/dispatch",
            &auth,
            Some(&json!({
                "company": "PV01",
                "work_order_id": wo_id,
                "work_center_id": "WC-MILL-2",
                "op_seq": 10,
                "planning_date": "2026-06-01"
            })),
        )
        .await;
        assert_eq!(st_disp, StatusCode::OK, "{disp_res}");
        assert_eq!(disp_res["data"]["work_center_id"], "WC-MILL-2");

        // 7. Exception triage persistence GET/POST!
        let (st_tr, tr_res) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/prairie-mrp/mrp/exceptions/triage",
            &auth,
            Some(&json!({
                "company": "PV01",
                "exception_key": "shortage:BODY-RAW",
                "status": "acknowledged",
                "note": "Expedite call placed"
            })),
        )
        .await;
        assert_eq!(st_tr, StatusCode::OK, "{tr_res}");
        assert_eq!(tr_res["data"]["triage"]["status"], "acknowledged");

        let (st_trl, trl_res) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/prairie-mrp/mrp/exceptions/triage?company=PV01",
            &auth,
            None,
        )
        .await;
        assert_eq!(st_trl, StatusCode::OK, "{trl_res}");
        assert_eq!(trl_res["data"]["triage"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn build_mrp_part_v2_honors_beskz_and_distinct_dzeit_plifz_lead_times() {
        let base_item = ItemRecord {
            id: PartId::new("P-BESKZ"),
            company: CompanyCode::new("PV01"),
            sku: "P-BESKZ".into(),
            name: "Valve Spool".into(),
            description: String::new(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: Decimal::from(40),
            default_sell_price: Decimal::from(90),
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
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        };
        let plant = PlantId::new("US-01");

        // BESKZ = "E" forces Make even on a Purchased item with no BOM and uses DZEIT.
        let s_e = PlantMrpSettings {
            procurement_type: Some("E".into()),
            lead_time_days: 10,
            in_house_production_days: Some(4),
            planned_delivery_days: Some(21),
            ..Default::default()
        };
        let p_e = build_mrp_part_v2(&base_item, &plant, &s_e, false);
        assert_eq!(p_e.make_or_buy, MakeOrBuyV2::Make);
        assert_eq!(p_e.lead_days, 4);

        // BESKZ = "F" forces Buy even on a Manufactured item with a BOM and uses PLIFZ.
        let mut mfg_item = base_item.clone();
        mfg_item.kind = ItemKind::Manufactured;
        let s_f = PlantMrpSettings {
            procurement_type: Some("F".into()),
            lead_time_days: 10,
            in_house_production_days: Some(3),
            planned_delivery_days: Some(18),
            ..Default::default()
        };
        let p_f = build_mrp_part_v2(&mfg_item, &plant, &s_f, true);
        assert_eq!(p_f.make_or_buy, MakeOrBuyV2::Buy);
        assert_eq!(p_f.lead_days, 18);

        // BESKZ = "X" falls back to BOM presence, picking DZEIT when Make and PLIFZ when Buy.
        let s_x = PlantMrpSettings {
            procurement_type: Some("X".into()),
            lead_time_days: 9,
            in_house_production_days: Some(5),
            planned_delivery_days: Some(14),
            ..Default::default()
        };
        let p_x_make = build_mrp_part_v2(&base_item, &plant, &s_x, true);
        assert_eq!(p_x_make.make_or_buy, MakeOrBuyV2::Make);
        assert_eq!(p_x_make.lead_days, 5);
        let p_x_buy = build_mrp_part_v2(&mfg_item, &plant, &s_x, false);
        assert_eq!(p_x_buy.make_or_buy, MakeOrBuyV2::Buy);
        assert_eq!(p_x_buy.lead_days, 14);
    }

    #[tokio::test]
    async fn md04_excludes_non_stock_service_and_empty_item_requisitions() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, _) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &auth,
            Some(&json!({
                "slug": "pr-filter-mrp",
                "legal_name": "PR Filter Co",
                "company_code": "PF01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);

        let db = state
            .open_tenant_for_master("pr-filter-mrp")
            .expect("open tenant db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_need = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();

        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("STK-100"),
                    company: CompanyCode::new("PF01"),
                    sku: "STK-100".into(),
                    name: "Stock Bearing".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(15),
                    default_sell_price: Decimal::from(35),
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
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            for (pr_id, item_id, cat) in [
                ("PR-STOCK-1", "STK-100", "stock"),
                ("PR-NS-1", "STK-100", "non_stock"),
                ("PR-NS-N", "STK-100", "N"),
                ("PR-SVC-1", "STK-100", "service"),
                ("PR-SVC-D", "STK-100", "D"),
                ("PR-EMPTY-1", "", "stock"),
            ] {
                MasterStore::create(
                    tx,
                    &PurchaseRequisitionRecord {
                        id: pr_id.into(),
                        company: CompanyCode::new("PF01"),
                        plant_id: PlantId::new("PF01-01"),
                        item_id: PartId::new(item_id),
                        qty: Decimal::from(5),
                        unit: Unit::Ea,
                        needed_date: d_need,
                        source_planned_order_id: None,
                        preferred_vendor_id: None,
                        buyer: None,
                        status: PurchaseRequisitionStatus::Open,
                        converted_po_id: None,
                        item_category: cat.into(),
                        description: Some(format!("Req {pr_id}")),
                        expense_account: None,
                        cost_center: None,
                        work_order_id: None,
                        estimated_unit_cost: Some(Decimal::from(15)),
                        currency: Some("USD".into()),
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed PRs");

        let hydrated = hydrate_live_tenant_mrp(
            &db,
            &CompanyCode::new("PF01"),
            None,
            d_plan,
            None,
        )
        .expect("hydrate mrp");
        let pr_receipt_ids: Vec<&str> = hydrated
            .mrp_v2
            .scheduled_receipts
            .iter()
            .filter(|r| matches!(r.source, SupplySource::PurchaseRequisition))
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(pr_receipt_ids, vec!["PR-STOCK-1"]);
    }

    #[test]
    fn map_master_strategy_handles_named_and_sap_consumption_modes() {
        let base = PlantMrpSettings {
            bwd_consumption_days: Some(12),
            fwd_consumption_days: Some(7),
            ..Default::default()
        };
        for (mode, exp_bwd, exp_fwd) in [
            (Some("1"), 12, 0),
            (Some("backward"), 12, 0),
            (Some("BACKWARD"), 12, 0),
            (Some("3"), 0, 7),
            (Some("forward"), 0, 7),
            (Some("Forward"), 0, 7),
            (Some("none"), 0, 0),
            (Some("0"), 0, 0),
            (Some("2"), 12, 7),
            (Some("4"), 12, 7),
            (Some("backward_forward"), 12, 7),
            (None, 12, 7),
        ] {
            let mut s = base.clone();
            s.consumption_mode = mode.map(ToOwned::to_owned);
            let mapped =
                map_master_strategy(MasterPlanningStrategy::PlanningWithFinalAssembly40, &s);
            assert_eq!(
                mapped,
                PlanningStrategy::PlanningWithFinalAssembly40 {
                    backward_days: exp_bwd,
                    forward_days: exp_fwd,
                },
                "unexpected Strategy 40 mapping for consumption_mode={mode:?}"
            );
        }
    }

    #[tokio::test]
    async fn md04_reports_other_plants_availability_and_live_expedite_inbound_transfers() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &auth,
            Some(&json!({
                "slug": "md04-xplant",
                "legal_name": "Cross-Plant MD04 Co",
                "company_code": "XP01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state
            .open_tenant_for_master("md04-xplant")
            .expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_req = NaiveDate::from_ymd_opt(2026, 6, 12).unwrap();

        let mut plant_mrp = BTreeMap::new();
        plant_mrp.insert("P100".to_string(), PlantMrpSettings::default());
        plant_mrp.insert("P200".to_string(), PlantMrpSettings::default());

        db.with_writer_tx(|tx| {
            for (pid, pname) in [
                ("P100", "Plant A — Primary Assembly"),
                ("P200", "Plant B — Regional Warehouse"),
            ] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("XP01"),
                        name: pname.to_string(),
                        address: bomcad_master::PostalAddress::default(),
                        country_iso2: "US".to_string(),
                        timezone: "America/Chicago".to_string(),
                        calendar_code: "STD".to_string(),
                    },
                )?;
            }
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("VALVE-SEAL"),
                    company: CompanyCode::new("XP01"),
                    sku: "VALVE-SEAL".to_string(),
                    name: "PTFE Cryo Valve Seal".to_string(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: Vec::new(),
                    standard_unit_cost_6dp: Decimal::from(18),
                    default_sell_price: Decimal::from(40),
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
                    plant_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-XP-1".to_string(),
                    company: CompanyCode::new("XP01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-XP-1"),
                    customer_po: Some("PO-XP-1".to_string()),
                    order_date: d_plan,
                    requested_date: Some(d_req),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: SalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 10,
                        item_id: PartId::new("VALVE-SEAL"),
                        description: "PTFE Cryo Valve Seal".to_string(),
                        qty_ordered: Decimal::from(15),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(40),
                        requested_date: Some(d_req),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed multi-plant MD04 fixture");

        // Receive 40 unrestricted units of VALVE-SEAL into Plant B (P200), leaving Plant A (P100) short by 15.
        let (st_mv, r_mv) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/md04-xplant/ledger/movements",
            &auth,
            Some(&json!({
                "movement_type": "101",
                "company": "XP01",
                "plant": "P200",
                "storage_location": "MAIN",
                "part_id": "VALVE-SEAL",
                "qty": "40",
                "unit": "ea",
                "unit_cost": "18.00",
                "posting_date": "2026-06-01",
                "reference": "INIT-P200"
            })),
        )
        .await;
        assert_eq!(st_mv, StatusCode::CREATED, "{r_mv}");

        // Query both `/mrp/md04?part_id=...` AND path-param convenience `/mrp/md04/{part_id}`!
        for uri in [
            "/api/v2/tenants/md04-xplant/mrp/md04?company=XP01&plant=P100&part_id=VALVE-SEAL&planning_date=2026-06-01",
            "/api/v2/tenants/md04-xplant/mrp/md04/VALVE-SEAL?company=XP01&plant=P100&planning_date=2026-06-01",
        ] {
            let (st_md04, r_md04) = send_json(&app, Method::GET, uri, &auth, None).await;
            assert_eq!(st_md04, StatusCode::OK, "{r_md04}");
            assert_eq!(r_md04["data"]["company"], "XP01");
            assert!(r_md04["data"]["mrp"]["md04"]["VALVE-SEAL"].is_object());

            let others = r_md04["data"]["other_plants_availability"]
                .as_array()
                .expect("other_plants_availability array");
            assert!(
                !others.iter().any(|p| p["plant_id"] == "P100"),
                "active plant P100 must be excluded from sibling availability: {others:?}"
            );
            let p200 = others
                .iter()
                .find(|p| p["plant_id"] == "P200")
                .expect("sibling plant P200 present");
            assert_eq!(p200["unrestricted_qty"], "40");
            assert_eq!(p200["net_available_qty"], "40");
            assert_eq!(p200["can_cover_shortage"], true);
            assert_eq!(p200["recommended_expedite_qty"], "15");
            assert_eq!(
                r_md04["data"]["active_inbound_transfers"]
                    .as_array()
                    .unwrap()
                    .len(),
                0
            );
        }

        // Expedite transfer of 15 units from P200 -> P100 (`dispatch_now: true`).
        let (st_exp, r_exp) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/md04-xplant/ops/transfers/expedite",
            &auth,
            Some(&json!({
                "company": "XP01",
                "from_plant_id": "P200",
                "to_plant_id": "P100",
                "part_id": "VALVE-SEAL",
                "qty": "15",
                "required_date": "2026-06-08",
                "posting_date": "2026-06-01",
                "priority": "expedite",
                "dispatch_now": true
            })),
        )
        .await;
        assert_eq!(st_exp, StatusCode::CREATED, "{r_exp}");
        assert_eq!(r_exp["data"]["dispatched"], true);

        // Re-query MD04 for P100: inbound STO now appears and P200 drops to 25 with 0 shortage left!
        let (st_after, r_after) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/md04-xplant/mrp/md04/VALVE-SEAL?company=XP01&plant=P100&planning_date=2026-06-01",
            &auth,
            None,
        )
        .await;
        assert_eq!(st_after, StatusCode::OK, "{r_after}");
        let inbound = r_after["data"]["active_inbound_transfers"]
            .as_array()
            .unwrap();
        assert_eq!(inbound.len(), 1);
        assert_eq!(inbound[0]["from_plant_id"], "P200");
        assert_eq!(inbound[0]["to_plant_id"], "P100");
        assert_eq!(inbound[0]["qty_in_transit"], "15");
        assert_eq!(inbound[0]["status"], "in_transit");

        let p200_after = r_after["data"]["other_plants_availability"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["plant_id"] == "P200")
            .expect("P200 after expedite");
        assert_eq!(p200_after["unrestricted_qty"], "25");
        assert_eq!(p200_after["net_available_qty"], "25");
        assert_eq!(p200_after["can_cover_shortage"], false);
        assert_eq!(p200_after["recommended_expedite_qty"], "0");
    }

    #[tokio::test]
    async fn planner_converts_planned_and_subcontract_orders_to_draft_po_and_omdu_cancel_gates_issued_po() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_auth,
            Some(&json!({
                "slug": "planner-po-co",
                "legal_name": "Planner PO Conversion Corp",
                "company_code": "PL01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let mint_token = |name: &'static str, role: &'static str| {
            let app = app.clone();
            let owner_auth = owner_auth.clone();
            async move {
                let (st_tok, r_tok) = send_json(
                    &app,
                    Method::POST,
                    "/api/v2/auth/tokens",
                    &owner_auth,
                    Some(&json!({
                        "name": name,
                        "tenant_slug": "planner-po-co",
                        "is_agent": false,
                        "roles": [role]
                    })),
                )
                .await;
                assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
                format!("Bearer {}", r_tok["data"]["token"].as_str().unwrap())
            }
        };
        let planner_auth = mint_token("planner-u", "planner").await;
        let buyer_auth = mint_token("buyer-u", "buyer").await;

        let db = state
            .open_tenant_for_master("planner-po-co")
            .expect("open db");
        let d_start = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();

        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("PL01"),
                    name: "Austin Main".into(),
                    address: Default::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            let mut sub_mrp = BTreeMap::new();
            sub_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    special_procurement: SpecialProcurement::Subcontract30,
                    preferred_vendor_id: Some(VendorId::new("V-PLATE")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("PART-BUY"),
                    company: CompanyCode::new("PL01"),
                    sku: "PART-BUY".into(),
                    name: "Machined Shaft".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(45),
                    default_sell_price: Decimal::from(90),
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
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("PART-SUB"),
                    company: CompanyCode::new("PL01"),
                    sku: "PART-SUB".into(),
                    name: "Anodized Spool".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(80),
                    default_sell_price: Decimal::from(160),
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
                    plant_mrp: sub_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            for (plo_id, part, kind) in [
                ("PLO-BUY-1", "PART-BUY", MasterPlannedOrderKind::Buy),
                ("PLO-SUB-1", "PART-SUB", MasterPlannedOrderKind::Subcontract),
                ("PLO-BUY-2", "PART-BUY", MasterPlannedOrderKind::Buy),
                ("PLO-BUY-3", "PART-BUY", MasterPlannedOrderKind::Buy),
            ] {
                MasterStore::create(
                    tx,
                    &PlannedOrderRecord {
                        id: plo_id.to_string(),
                        company: CompanyCode::new("PL01"),
                        plant_id: PlantId::new("P100"),
                        part_id: PartId::new(part),
                        segment: None,
                        kind,
                        qty: Decimal::from(10),
                        start_date: d_start,
                        due_date: d_due,
                        firmed: true,
                        root_pegging_ref: None,
                        source_plant: None,
                        status: PlannedOrderStatus::Planned,
                        converted_ref: None,
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed planned orders");

        // Planner converts standard buy PLO to Draft PO when omitting status.
        let (st_draft, r_draft) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/planned-orders/PLO-BUY-1/convert",
            &planner_auth,
            Some(&json!({
                "company": "PL01",
                "planning_date": "2026-06-01",
                "target": "po",
                "vendor_id": "V-MAIN"
            })),
        )
        .await;
        assert_eq!(st_draft, StatusCode::CREATED, "{r_draft}");
        assert_eq!(r_draft["data"]["converted_kind"], "purchase_order");
        assert_eq!(r_draft["data"]["document"]["status"], "draft");
        let draft_po_id = r_draft["data"]["converted_id"].as_str().unwrap().to_string();
        let replayed_draft = PurchaseOrder::replay_from_store_for_company(
            db.as_ref(),
            &CompanyCode::new("PL01"),
            &draft_po_id,
        )
        .expect("replay draft po");
        assert_eq!(replayed_draft.status, PoStatus::Draft);

        // Planner converts subcontract PLO to Draft subcontract PO cleanly.
        let (st_sub, r_sub) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/planned-orders/PLO-SUB-1/convert",
            &planner_auth,
            Some(&json!({
                "company": "PL01",
                "planning_date": "2026-06-01"
            })),
        )
        .await;
        assert_eq!(st_sub, StatusCode::CREATED, "{r_sub}");
        assert_eq!(r_sub["data"]["converted_kind"], "subcontract_purchase_order");
        assert_eq!(r_sub["data"]["document"]["is_subcontract"], true);
        assert_eq!(r_sub["data"]["document"]["status"], "draft");

        // Planner receives 403 when attempting direct Issued PO conversion.
        for body in [
            json!({
                "company": "PL01",
                "planning_date": "2026-06-01",
                "target": "po",
                "status": "issued"
            }),
            json!({
                "company": "PL01",
                "planning_date": "2026-06-01",
                "target": "po",
                "issue_immediately": true
            }),
        ] {
            let (st_forb, r_forb) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/planner-po-co/mrp/planned-orders/PLO-BUY-2/convert",
                &planner_auth,
                Some(&body),
            )
            .await;
            assert_eq!(st_forb, StatusCode::FORBIDDEN, "{r_forb}");
        }

        // Planner batch-converts PLO-BUY-2 to Draft PO, while issue_immediately returns 403.
        let (st_bc_forb, r_bc_forb) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/planned-orders/batch-convert",
            &planner_auth,
            Some(&json!({
                "company": "PL01",
                "planning_date": "2026-06-01",
                "conversions": [
                    { "planned_order_id": "PLO-BUY-2", "target": "po", "issue_immediately": true }
                ]
            })),
        )
        .await;
        assert_eq!(st_bc_forb, StatusCode::FORBIDDEN, "{r_bc_forb}");

        let (st_bc_ok, r_bc_ok) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/planned-orders/batch-convert",
            &planner_auth,
            Some(&json!({
                "company": "PL01",
                "planning_date": "2026-06-01",
                "conversions": [
                    { "planned_order_id": "PLO-BUY-2", "target": "po" }
                ]
            })),
        )
        .await;
        assert_eq!(st_bc_ok, StatusCode::CREATED, "{r_bc_ok}");
        assert_eq!(r_bc_ok["data"]["converted"][0]["document"]["status"], "draft");

        // Buyer converts PLO-BUY-3 directly to an Issued PO.
        let (st_buyer, r_buyer) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/planned-orders/PLO-BUY-3/convert",
            &buyer_auth,
            Some(&json!({
                "company": "PL01",
                "planning_date": "2026-06-01",
                "target": "po"
            })),
        )
        .await;
        assert_eq!(st_buyer, StatusCode::CREATED, "{r_buyer}");
        assert_eq!(r_buyer["data"]["document"]["status"], "issued");
        let issued_po_id = r_buyer["data"]["converted_id"].as_str().unwrap().to_string();

        // OMDU cancel: Planner cancels Draft PO cleanly, gets 403 on Issued PO, Buyer cancels Issued PO.
        let (st_can_draft, r_can_draft) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "PL01",
                "reference_id": draft_po_id,
                "action": "cancel",
                "reason": "Demand removed before vendor release"
            })),
        )
        .await;
        assert_eq!(st_can_draft, StatusCode::OK, "{r_can_draft}");
        assert_eq!(r_can_draft["data"]["document"]["status"], "cancelled");

        let (st_can_issued_forb, r_can_issued_forb) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "PL01",
                "reference_id": issued_po_id,
                "action": "cancel",
                "reason": "Attempted planner cancel on issued vendor PO"
            })),
        )
        .await;
        assert_eq!(st_can_issued_forb, StatusCode::FORBIDDEN, "{r_can_issued_forb}");

        let (st_can_issued_ok, r_can_issued_ok) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/planner-po-co/mrp/exceptions/execute",
            &buyer_auth,
            Some(&json!({
                "company": "PL01",
                "reference_id": issued_po_id,
                "action": "cancel",
                "reason": "Buyer cancelled vendor order"
            })),
        )
        .await;
        assert_eq!(st_can_issued_ok, StatusCode::OK, "{r_can_issued_ok}");
        assert_eq!(r_can_issued_ok["data"]["document"]["status"], "cancelled");
    }

    #[tokio::test]
    async fn mrp_exception_execute_handles_bucket_shortages_and_ephemeral_live_planned_orders() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_auth,
            Some(&json!({
                "slug": "bucket-plo-co",
                "legal_name": "Bucket and Live PLO Co",
                "company_code": "BP01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_tok, r_tok) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_auth,
            Some(&json!({
                "name": "planner-bp",
                "tenant_slug": "bucket-plo-co",
                "is_agent": false,
                "roles": ["planner"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
        let planner_auth = format!("Bearer {}", r_tok["data"]["token"].as_str().unwrap());

        let db = state
            .open_tenant_for_master("bucket-plo-co")
            .expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 5).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("BP01"),
                    name: "Austin Main".into(),
                    address: Default::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            let mut buy_mrp = BTreeMap::new();
            buy_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    safety_stock: Decimal::from(10),
                    lead_time_days: 5,
                    preferred_vendor_id: Some(VendorId::new("V-BUY-1")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("BUY-EXC"),
                    company: CompanyCode::new("BP01"),
                    sku: "BUY-EXC".into(),
                    name: "Purchased Sensor".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(30),
                    default_sell_price: Decimal::from(60),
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
                    plant_mrp: buy_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            let mut make_mrp = BTreeMap::new();
            make_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    safety_stock: Decimal::from(4),
                    lead_time_days: 5,
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("MAKE-EXC"),
                    company: CompanyCode::new("BP01"),
                    sku: "MAKE-EXC".into(),
                    name: "Assembled Actuator".into(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(110),
                    default_sell_price: Decimal::from(220),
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
                    plant_mrp: make_mrp,
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("E".into()),
                },
            )?;
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-MAKE-EXC".into(),
                    company: CompanyCode::new("BP01"),
                    plant_id: PlantId::new("P100"),
                    parent_item_id: PartId::new("MAKE-EXC"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::ONE,
                    lines: vec![BomLineRecord {
                        component_item_id: PartId::new("BUY-EXC"),
                        qty_per: Decimal::from(2),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(10),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    }],
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-BP-1".into(),
                    company: CompanyCode::new("BP01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-BP"),
                    customer_po: None,
                    order_date: d_plan,
                    requested_date: Some(d_due),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: SalesOrderStatus::Confirmed,
                    lines: vec![
                        SalesOrderLineRecord {
                            line_no: 10,
                            item_id: PartId::new("BUY-EXC"),
                            description: "Purchased Sensor".into(),
                            qty_ordered: Decimal::from(6),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(60),
                            requested_date: Some(d_due),
                            wbs_id: None,
                            configuration_json: None,
                            configured_sku: None,
                            configured_file_id: None,
                            is_configured_mto: false,
                            configured_bom_json: None,
                            configured_routing_json: None,
                        },
                        SalesOrderLineRecord {
                            line_no: 20,
                            item_id: PartId::new("MAKE-EXC"),
                            description: "Assembled Actuator".into(),
                            qty_ordered: Decimal::from(3),
                            qty_shipped: Decimal::ZERO,
                            unit: Unit::Ea,
                            unit_price: Decimal::from(220),
                            requested_date: Some(d_due),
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
        .expect("seed bucket/plo tenant");

        // Read live MD04 without calling /mrp/run so planned orders remain ephemeral.
        let (st_md04, md04) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/bucket-plo-co/mrp/md04?company=BP01&planning_date=2026-06-01",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_md04, StatusCode::OK, "{md04}");
        let excs = md04["data"]["mrp"]["exceptions"]
            .as_array()
            .expect("live exceptions");
        let buy_bucket = excs
            .iter()
            .find(|e| {
                e["part_id"] == "BUY-EXC"
                    && e["reference_id"]
                        .as_str()
                        .is_some_and(|r| r.starts_with("BUCKET-"))
            })
            .expect("BUY-EXC bucket exception");
        let make_bucket = excs
            .iter()
            .find(|e| {
                e["part_id"] == "MAKE-EXC"
                    && e["reference_id"]
                        .as_str()
                        .is_some_and(|r| r.starts_with("BUCKET-"))
            })
            .expect("MAKE-EXC bucket exception");
        let initial_buy_plo_id = md04["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("live planned orders")
            .iter()
            .find(|p| p["part_id"] == "BUY-EXC")
            .expect("ephemeral BUY-EXC PLO")["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(initial_buy_plo_id.starts_with("PLO-"));

        // Execute create_order on BUY-EXC BUCKET-* -> Draft PO.
        let (st_b1, r_b1) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/bucket-plo-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "BP01",
                "planning_date": "2026-06-01",
                "exception_code": "safety_stock_breach",
                "reference_id": buy_bucket["reference_id"],
                "action": "create_order",
                "part_id": "BUY-EXC",
                "plant_id": "P100"
            })),
        )
        .await;
        assert_eq!(st_b1, StatusCode::OK, "{r_b1}");
        assert_eq!(r_b1["data"]["status"], "executed");
        assert_eq!(r_b1["data"]["order_kind"], "purchase_order");
        assert!(
            r_b1["data"]["created_order_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("PO-"))
        );
        assert_eq!(r_b1["data"]["purchase_order"]["status"], "draft");

        // Refresh MD04 after Draft PO netting to resolve the live ephemeral PLO-* id.
        let (st_md04_after, md04_after) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/bucket-plo-co/mrp/md04?company=BP01&planning_date=2026-06-01",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_md04_after, StatusCode::OK, "{md04_after}");
        let refreshed_live_plo = md04_after["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("live planned orders after draft po")
            .iter()
            .find(|p| p["part_id"] == "BUY-EXC" || p["part_id"] == "MAKE-EXC")
            .expect("ephemeral live PLO after draft po");
        let refreshed_plo_id = refreshed_live_plo["id"].as_str().unwrap().to_string();

        // Execute expedite on ephemeral live past-due PLO-* -> persisted, firmed, and advanced to planning_date.
        let (st_plo, r_plo) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/bucket-plo-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "BP01",
                "planning_date": "2026-06-01",
                "exception_code": "past_due",
                "reference_id": refreshed_plo_id,
                "action": "expedite",
                "target_date": "2026-06-03"
            })),
        )
        .await;
        assert_eq!(st_plo, StatusCode::OK, "{r_plo}");
        assert_eq!(r_plo["data"]["status"], "executed");
        assert_eq!(r_plo["data"]["order_kind"], "planned_order");
        let stored_plo = db
            .with_reader(|conn| MasterStore::get::<PlannedOrderRecord>(conn, &refreshed_plo_id))
            .unwrap()
            .expect("ephemeral PLO persisted into MasterStore");
        assert!(stored_plo.data.firmed);
        assert_eq!(stored_plo.data.status, PlannedOrderStatus::Firmed);
        assert!(
            stored_plo.data.start_date >= d_plan,
            "past-due PLO start_date must advance to at least planning_date: {:?}",
            stored_plo.data
        );
        assert!(
            stored_plo.data.due_date >= NaiveDate::from_ymd_opt(2026, 6, 3).unwrap(),
            "past-due PLO due_date must advance to preserve lead time: {:?}",
            stored_plo.data
        );

        // Execute create_order on MAKE-EXC BUCKET-* -> WorkOrder with hydrated BOM components.
        let (st_b2, r_b2) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/bucket-plo-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "BP01",
                "planning_date": "2026-06-01",
                "exception_code": "safety_stock_breach",
                "reference_id": make_bucket["reference_id"],
                "action": "create_order",
                "part_id": "MAKE-EXC",
                "plant": "P100",
                "qty": "5"
            })),
        )
        .await;
        assert_eq!(st_b2, StatusCode::OK, "{r_b2}");
        assert_eq!(r_b2["data"]["status"], "executed");
        assert_eq!(r_b2["data"]["order_kind"], "work_order");
        assert_eq!(
            r_b2["data"]["work_order"]["components"][0]["part_id"],
            "BUY-EXC"
        );
        assert_eq!(
            r_b2["data"]["work_order"]["components"][0]["qty_required"],
            "10"
        );
    }

    #[tokio::test]
    async fn cm25_dispatch_isolates_per_order_override_without_mutating_routing_and_blocks_cross_plant() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &auth,
            Some(&json!({
                "slug": "cm25-guard-co",
                "legal_name": "CM25 Guard Corp",
                "company_code": "CG01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state
            .open_tenant_for_master("cm25-guard-co")
            .expect("open db");
        let d_start = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        db.with_writer_tx(|tx| {
            for (pid, name) in [("P100", "Milwaukee"), ("P200", "Stuttgart")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("CG01"),
                        name: name.into(),
                        address: Default::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            for (wc_id, plant_id, code, alt) in [
                ("WC-MKE-1", "P100", "MKE1", Some("WC-MKE-2".to_string())),
                ("WC-MKE-2", "P100", "MKE2", None),
                ("WC-STG-1", "P200", "STG1", None),
            ] {
                MasterStore::create(
                    tx,
                    &WorkCenterRecord {
                        id: wc_id.into(),
                        company: CompanyCode::new("CG01"),
                        plant_id: PlantId::new(plant_id),
                        code: code.into(),
                        name: wc_id.into(),
                        daily_capacity_minutes: 480,
                        shifts_per_day: 1,
                        machine_count: 1,
                        labor_rate_per_hr: Decimal::from(70),
                        setup_rate_per_hr: None,
                        machine_overhead_rate_per_hr: Decimal::from(45),
                        alternate_wc_id: alt,
                        equipment_ids: vec![],
                    },
                )?;
            }
            let mut item_mrp = BTreeMap::new();
            item_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    lead_time_days: 5,
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("SHAFT-CM25"),
                    company: CompanyCode::new("CG01"),
                    sku: "SHAFT-CM25".into(),
                    name: "Drive Shaft".into(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(90),
                    default_sell_price: Decimal::from(200),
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
                    plant_mrp: item_mrp,
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("E".into()),
                },
            )?;
            MasterStore::create(
                tx,
                &RoutingRecord {
                    id: "RTG-CM25-1".into(),
                    company: CompanyCode::new("CG01"),
                    plant_id: PlantId::new("P100"),
                    item_id: PartId::new("SHAFT-CM25"),
                    revision: Revision::new("A"),
                    ops: vec![RoutingOpRecord {
                        op_seq: 10,
                        name: "CNC Turn".into(),
                        work_center_id: "WC-MKE-1".into(),
                        setup_minutes: Decimal::from(20),
                        run_minutes_per_unit: Decimal::from(15),
                        is_outside_process: false,
                        subcontract_vendor_id: None,
                        outside_min_lot_charge: None,
                        outside_per_unit_charge: None,
                        inspection_plan_id: None,
                    }],
                },
            )?;
            for wo_id in ["WO-CM25-1", "WO-CM25-2"] {
                MasterStore::create(
                    tx,
                    &WorkOrderRecord {
                        id: wo_id.into(),
                        company: CompanyCode::new("CG01"),
                        plant_id: PlantId::new("P100"),
                        item_id: PartId::new("SHAFT-CM25"),
                        revision: Revision::new("A"),
                        qty_ordered: Decimal::from(5),
                        qty_completed: Decimal::ZERO,
                        qty_scrapped: Decimal::ZERO,
                        qty_remake: Decimal::ZERO,
                        sales_order_id: None,
                        wbs_id: None,
                        bom_id: None,
                        routing_id: Some("RTG-CM25-1".into()),
                        start_date: d_start,
                        due_date: d_due,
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
                        components: vec![],
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed cm25 guard tenant");

        // Cross-plant dispatch (P200 WC for P100 WO) returns 422 Validation Error.
        let (st_xplant, r_xplant) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/cm25-guard-co/mrp/cm25/dispatch",
            &auth,
            Some(&json!({
                "company": "CG01",
                "work_order_id": "WO-CM25-1",
                "work_center_id": "WC-STG-1",
                "op_seq": 10,
                "planning_date": "2026-06-01"
            })),
        )
        .await;
        assert_eq!(st_xplant, StatusCode::UNPROCESSABLE_ENTITY, "{r_xplant}");

        // Same-plant dispatch moves only WO-CM25-1 onto WC-MKE-2 without mutating RTG-CM25-1.
        let (st_ok, r_ok) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/cm25-guard-co/mrp/cm25/dispatch",
            &auth,
            Some(&json!({
                "company": "CG01",
                "work_order_id": "WO-CM25-1",
                "work_center_id": "WC-MKE-2",
                "op_seq": 10,
                "planning_date": "2026-06-01"
            })),
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK, "{r_ok}");

        let ops = r_ok["data"]["schedule"]["scheduled_operations"]
            .as_array()
            .expect("scheduled operations");
        let wo1_op = ops
            .iter()
            .find(|o| o["order_id"] == "WO-CM25-1" && o["op_seq"] == 10)
            .expect("WO-CM25-1 op 10");
        let wo2_op = ops
            .iter()
            .find(|o| o["order_id"] == "WO-CM25-2" && o["op_seq"] == 10)
            .expect("WO-CM25-2 op 10");
        assert_eq!(wo1_op["work_center_id"], "WC-MKE-2");
        assert_eq!(wo1_op["part_id"], "SHAFT-CM25");
        assert_eq!(wo2_op["work_center_id"], "WC-MKE-1");
        assert_eq!(wo2_op["part_id"], "SHAFT-CM25");

        let stored_rtg = db
            .with_reader(|conn| MasterStore::get::<RoutingRecord>(conn, "RTG-CM25-1"))
            .unwrap()
            .expect("routing record");
        assert_eq!(stored_rtg.version, 1);
        assert_eq!(stored_rtg.data.ops[0].work_center_id, "WC-MKE-1");
    }

    #[tokio::test]
    async fn mrp_convert_planned_order_hydrates_work_order_components() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open V2State"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &auth,
            Some(&json!({
                "slug": "mrp-wo-comp-co",
                "legal_name": "MRP WO Component Hydration Co",
                "company_code": "MC01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let db = state
            .open_tenant_for_master("mrp-wo-comp-co")
            .expect("open db");
        let d_start = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("MC01"),
                    name: "Austin Plant".into(),
                    address: Default::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            for (id, name, kind) in [
                ("ASSY-HYD", "Hydraulic Assembly", ItemKind::Manufactured),
                ("COMP-HYD", "Seal Kit", ItemKind::Purchased),
            ] {
                MasterStore::create(
                    tx,
                    &ItemRecord {
                        id: PartId::new(id),
                        company: CompanyCode::new("MC01"),
                        sku: id.into(),
                        name: name.into(),
                        description: String::new(),
                        kind,
                        base_unit: Unit::Ea,
                        uom_conversions: vec![],
                        standard_unit_cost_6dp: Decimal::from(20),
                        default_sell_price: Decimal::from(50),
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
            MasterStore::create(
                tx,
                &BomRecord {
                    id: "BOM-ASSY-HYD".into(),
                    company: CompanyCode::new("MC01"),
                    plant_id: PlantId::new("P100"),
                    parent_item_id: PartId::new("ASSY-HYD"),
                    revision: Revision::new("A"),
                    alt_bom: "01".into(),
                    valid_from: None,
                    valid_to: None,
                    base_qty: Decimal::from(2),
                    lines: vec![BomLineRecord {
                        component_item_id: PartId::new("COMP-HYD"),
                        qty_per: Decimal::from(6),
                        unit: Unit::Ea,
                        component_scrap_pct: Decimal::ZERO,
                        is_phantom: false,
                        operation_seq: Some(10),
                        is_optional: false,
                        effective_from: None,
                        effective_to: None,
                        alt_group: None,
                        usage_probability_pct: None,
                        is_co_product: false,
                        is_by_product: false,
                    }],
                },
            )?;
            MasterStore::create(
                tx,
                &PlannedOrderRecord {
                    id: "PLO-HYD-1".into(),
                    company: CompanyCode::new("MC01"),
                    plant_id: PlantId::new("P100"),
                    part_id: PartId::new("ASSY-HYD"),
                    segment: None,
                    kind: MasterPlannedOrderKind::Make,
                    qty: Decimal::from(5),
                    start_date: d_start,
                    due_date: d_due,
                    firmed: true,
                    root_pegging_ref: None,
                    source_plant: None,
                    status: PlannedOrderStatus::Firmed,
                    converted_ref: None,
                },
            )?;
            Ok(())
        })
        .expect("seed mrp wo comp tenant");

        let (st_conv, r_conv) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/mrp-wo-comp-co/mrp/planned-orders/PLO-HYD-1/convert",
            &auth,
            Some(&json!({
                "company": "MC01",
                "planning_date": "2026-06-01",
                "target": "wo"
            })),
        )
        .await;
        assert_eq!(st_conv, StatusCode::CREATED, "{r_conv}");
        let wo_id = r_conv["data"]["converted_id"].as_str().unwrap().to_string();
        let stored_wo = db
            .with_reader(|conn| MasterStore::get::<WorkOrderRecord>(conn, &wo_id))
            .unwrap()
            .expect("persisted WorkOrderRecord");
        assert_eq!(stored_wo.data.components.len(), 1);
        assert_eq!(stored_wo.data.components[0].part_id.as_str(), "COMP-HYD");
        assert_eq!(stored_wo.data.components[0].qty_required, Decimal::from(15));
        assert_eq!(stored_wo.data.components[0].qty_issued, Decimal::ZERO);
    }

    #[tokio::test]
    async fn past_due_planned_order_reschedule_and_expedite_advance_start_and_due_dates() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open state"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_auth,
            Some(&json!({
                "slug": "plo-past-due-co",
                "legal_name": "Past Due PLO Corp",
                "company_code": "PD01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_tok, r_tok) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_auth,
            Some(&json!({
                "name": "planner-pd",
                "tenant_slug": "plo-past-due-co",
                "is_agent": false,
                "roles": ["planner"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
        let planner_auth = format!("Bearer {}", r_tok["data"]["token"].as_str().unwrap());

        let db = state
            .open_tenant_for_master("plo-past-due-co")
            .expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("PD01"),
                    name: "Milwaukee Main".into(),
                    address: Default::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            let mut mrp_cfg = BTreeMap::new();
            mrp_cfg.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    lead_time_days: 7,
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("PUMP-PD"),
                    company: CompanyCode::new("PD01"),
                    sku: "PUMP-PD".into(),
                    name: "Hydraulic Pump".into(),
                    description: String::new(),
                    kind: ItemKind::Manufactured,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(120),
                    default_sell_price: Decimal::from(240),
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
                    plant_mrp: mrp_cfg,
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("E".into()),
                },
            )?;
            for (id, start, due) in [
                (
                    "PLO-PAST-1",
                    NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                    NaiveDate::from_ymd_opt(2026, 6, 8).unwrap(),
                ),
                (
                    "PLO-PAST-2",
                    NaiveDate::from_ymd_opt(2026, 6, 5).unwrap(),
                    NaiveDate::from_ymd_opt(2026, 6, 12).unwrap(),
                ),
                (
                    "PLO-PAST-3",
                    NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
                    NaiveDate::from_ymd_opt(2026, 6, 8).unwrap(),
                ),
            ] {
                MasterStore::create(
                    tx,
                    &PlannedOrderRecord {
                        id: id.into(),
                        company: CompanyCode::new("PD01"),
                        plant_id: PlantId::new("P100"),
                        part_id: PartId::new("PUMP-PD"),
                        segment: None,
                        kind: MasterPlannedOrderKind::Make,
                        qty: Decimal::from(5),
                        start_date: start,
                        due_date: due,
                        firmed: false,
                        root_pegging_ref: None,
                        source_plant: None,
                        status: PlannedOrderStatus::Planned,
                        converted_ref: None,
                    },
                )?;
            }
            Ok(())
        })
        .expect("seed past-due PLOs");

        // Reschedule past-due PLO-PAST-1 with target inside lead time advances start to planning_date.
        let (st1, r1) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/plo-past-due-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "PD01",
                "planning_date": d_plan.to_string(),
                "exception_code": "06",
                "reference_id": "PLO-PAST-1",
                "action": "reschedule",
                "target_date": "2026-06-12"
            })),
        )
        .await;
        assert_eq!(st1, StatusCode::OK, "{r1}");
        assert_eq!(r1["data"]["planned_order"]["start_date"], "2026-06-10");
        assert_eq!(r1["data"]["planned_order"]["due_date"], "2026-06-17");

        // Expedite past-due PLO-PAST-2 without target_date advances start to planning_date and due to planning_date + 7.
        let (st2, r2) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/plo-past-due-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "PD01",
                "planning_date": d_plan.to_string(),
                "exception_code": "06",
                "reference_id": "PLO-PAST-2",
                "action": "expedite"
            })),
        )
        .await;
        assert_eq!(st2, StatusCode::OK, "{r2}");
        assert_eq!(r2["data"]["planned_order"]["start_date"], "2026-06-10");
        assert_eq!(r2["data"]["planned_order"]["due_date"], "2026-06-17");

        // Reschedule past-due PLO-PAST-3 to a far-future target honors target_date - lead_time.
        let (st3, r3) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/plo-past-due-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "PD01",
                "planning_date": d_plan.to_string(),
                "exception_code": "06",
                "reference_id": "PLO-PAST-3",
                "action": "reschedule",
                "target_date": "2026-06-25"
            })),
        )
        .await;
        assert_eq!(st3, StatusCode::OK, "{r3}");
        assert_eq!(r3["data"]["planned_order"]["start_date"], "2026-06-18");
        assert_eq!(r3["data"]["planned_order"]["due_date"], "2026-06-25");
    }

    #[tokio::test]
    async fn mrp_nets_open_draft_purchase_orders_and_stops_buy_shortage_loop() {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open state"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_auth,
            Some(&json!({
                "slug": "draft-po-net-co",
                "legal_name": "Draft PO Netting Corp",
                "company_code": "DP01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_tok, r_tok) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_auth,
            Some(&json!({
                "name": "planner-dp",
                "tenant_slug": "draft-po-net-co",
                "is_agent": false,
                "roles": ["planner"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
        let planner_auth = format!("Bearer {}", r_tok["data"]["token"].as_str().unwrap());

        let db = state
            .open_tenant_for_master("draft-po-net-co")
            .expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let d_due = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::create(
                tx,
                &PlantRecord {
                    plant_id: PlantId::new("P100"),
                    company: CompanyCode::new("DP01"),
                    name: "Austin Main".into(),
                    address: Default::default(),
                    country_iso2: "US".into(),
                    timezone: "America/Chicago".into(),
                    calendar_code: "STD".into(),
                },
            )?;
            let mut buy_mrp = BTreeMap::new();
            buy_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    safety_stock: Decimal::ZERO,
                    lead_time_days: 5,
                    preferred_vendor_id: Some(VendorId::new("V-BOLT")),
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("BOLT-M8"),
                    company: CompanyCode::new("DP01"),
                    sku: "BOLT-M8".into(),
                    name: "M8 Socket Head Bolt".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(2),
                    default_sell_price: Decimal::from(5),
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
                    plant_mrp: buy_mrp,
                    revision: None,
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-DP-1".into(),
                    company: CompanyCode::new("DP01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-DP"),
                    customer_po: None,
                    order_date: d_plan,
                    requested_date: Some(d_due),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: SalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 10,
                        item_id: PartId::new("BOLT-M8"),
                        description: "M8 Socket Head Bolt".into(),
                        qty_ordered: Decimal::from(20),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(5),
                        requested_date: Some(d_due),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed draft po tenant");

        // Initial MD04 shows a 20-unit Buy planned order for BOLT-M8.
        let (st_m1, m1) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/draft-po-net-co/mrp/md04?company=DP01&part_id=BOLT-M8&planning_date=2026-06-01",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_m1, StatusCode::OK, "{m1}");
        let buy_plo_id = m1["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("planned orders")
            .iter()
            .find(|p| p["part_id"] == "BOLT-M8")
            .expect("initial BOLT-M8 PLO")["id"]
            .as_str()
            .unwrap()
            .to_string();

        // Planner creates a Draft PO via exception execution.
        let (st_exec, r_exec) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/draft-po-net-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "DP01",
                "planning_date": "2026-06-01",
                "exception_code": "shortage",
                "reference_id": buy_plo_id,
                "action": "create_order",
                "part_id": "BOLT-M8",
                "plant_id": "P100"
            })),
        )
        .await;
        assert_eq!(st_exec, StatusCode::OK, "{r_exec}");
        assert_eq!(r_exec["data"]["purchase_order"]["status"], "draft");
        let draft_po_id = r_exec["data"]["created_order_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Next MD04 nets the open Draft PO and generates no duplicate planned order.
        let (st_m2, m2) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/draft-po-net-co/mrp/md04?company=DP01&part_id=BOLT-M8&planning_date=2026-06-01",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_m2, StatusCode::OK, "{m2}");
        let plos_after = m2["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("planned orders after draft po");
        assert!(
            !plos_after.iter().any(|p| p["part_id"] == "BOLT-M8"),
            "open Draft PO should satisfy BOLT-M8 shortage without regenerating a PLO: {plos_after:?}"
        );
        let rows_after = m2["data"]["mrp"]["md04"]["BOLT-M8"]["rows"]
            .as_array()
            .expect("md04 rows after draft po");
        assert!(
            rows_after.iter().any(|r| {
                r["reference_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with(&draft_po_id))
            }),
            "open Draft PO should appear as a scheduled receipt in MD04: {rows_after:?}"
        );

        // Cancelling the Draft PO restores the shortage and Buy planned order.
        let (st_can, r_can) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/draft-po-net-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "DP01",
                "planning_date": "2026-06-01",
                "reference_id": draft_po_id,
                "action": "cancel",
                "reason": "Cancelled draft order"
            })),
        )
        .await;
        assert_eq!(st_can, StatusCode::OK, "{r_can}");

        let (st_m3, m3) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/draft-po-net-co/mrp/md04?company=DP01&part_id=BOLT-M8&planning_date=2026-06-01",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_m3, StatusCode::OK, "{m3}");
        assert!(
            m3["data"]["mrp"]["planned_orders"]
                .as_array()
                .expect("planned orders after cancel")
                .iter()
                .any(|p| p["part_id"] == "BOLT-M8"),
            "cancelled Draft PO should no longer supply MRP: {m3}"
        );
    }

    #[tokio::test]
    async fn live_past_due_plo_reschedule_preserves_qty_prevents_self_reversal_and_stops_duplicates()
    {
        let state = Arc::new(V2State::open_in_temp(3480).expect("open state"));
        let owner_token = state.loopback_token().expect("loopback token").to_string();
        let owner_auth = format!("Bearer {owner_token}");
        let app = v2_router(state.clone());

        let (st, created) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants",
            &owner_auth,
            Some(&json!({
                "slug": "plo-resched-co",
                "legal_name": "PLO Reschedule Guard Corp",
                "company_code": "PR01",
                "business_profile": "enterprise_mfg"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{created}");

        let (st_tok, r_tok) = send_json(
            &app,
            Method::POST,
            "/api/v2/auth/tokens",
            &owner_auth,
            Some(&json!({
                "name": "planner-pr",
                "tenant_slug": "plo-resched-co",
                "is_agent": false,
                "roles": ["planner"]
            })),
        )
        .await;
        assert_eq!(st_tok, StatusCode::CREATED, "{r_tok}");
        let planner_auth = format!("Bearer {}", r_tok["data"]["token"].as_str().unwrap());

        let db = state
            .open_tenant_for_master("plo-resched-co")
            .expect("open db");
        let d_plan = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        db.with_writer_tx(|tx| {
            for (pid, name) in [("P100", "Milwaukee Main"), ("P200", "Stuttgart Hub")] {
                MasterStore::create(
                    tx,
                    &PlantRecord {
                        plant_id: PlantId::new(pid),
                        company: CompanyCode::new("PR01"),
                        name: name.into(),
                        address: Default::default(),
                        country_iso2: "US".into(),
                        timezone: "America/Chicago".into(),
                        calendar_code: "STD".into(),
                    },
                )?;
            }
            let mut plant_mrp = BTreeMap::new();
            plant_mrp.insert(
                "P100".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    lead_time_days: 8,
                    special_procurement: SpecialProcurement::StoTransfer40,
                    source_plant: Some(PlantId::new("P200")),
                    ..Default::default()
                },
            );
            plant_mrp.insert(
                "P200".to_string(),
                PlantMrpSettings {
                    mrp_type: MasterMrpType::PD,
                    lead_time_days: 5,
                    ..Default::default()
                },
            );
            MasterStore::create(
                tx,
                &ItemRecord {
                    id: PartId::new("MHC-BODY-01"),
                    company: CompanyCode::new("PR01"),
                    sku: "MHC-BODY-01".into(),
                    name: "Machined Valve Body".into(),
                    description: String::new(),
                    kind: ItemKind::Purchased,
                    base_unit: Unit::Ea,
                    uom_conversions: vec![],
                    standard_unit_cost_6dp: Decimal::from(90),
                    default_sell_price: Decimal::from(180),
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
                    plant_mrp,
                    revision: Some(Revision::new("A")),
                    material_status: None,
                    purchasing_group: None,
                    procurement_type: Some("F".into()),
                },
            )?;
            MasterStore::create(
                tx,
                &SalesOrderRecord {
                    id: "SO-PR-1".into(),
                    company: CompanyCode::new("PR01"),
                    plant_id: PlantId::new("P100"),
                    customer_id: CustomerId::new("CUST-PR"),
                    customer_po: None,
                    order_date: d_plan,
                    requested_date: Some(d_plan),
                    currency: Currency::USD,
                    payment_terms_days: 30,
                    bill_to: None,
                    ship_to: None,
                    status: SalesOrderStatus::Confirmed,
                    lines: vec![SalesOrderLineRecord {
                        line_no: 10,
                        item_id: PartId::new("MHC-BODY-01"),
                        description: "Machined Valve Body".into(),
                        qty_ordered: Decimal::from(9),
                        qty_shipped: Decimal::ZERO,
                        unit: Unit::Ea,
                        unit_price: Decimal::from(180),
                        requested_date: Some(d_plan),
                        wbs_id: None,
                        configuration_json: None,
                        configured_sku: None,
                        configured_file_id: None,
                        is_configured_mto: false,
                        configured_bom_json: None,
                        configured_routing_json: None,
                    }],
                    delivery_block: None,
                    billing_block: None,
                    credit_status: None,
                    partners: None,
                    notes: Vec::new(),
                },
            )?;
            Ok(())
        })
        .expect("seed plo reschedule tenant");

        // Initial MD04 emits a 9-ea past-due live transfer PLO for P100.
        let (st_m1, m1) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/plo-resched-co/mrp/md04?company=PR01&plant=P100&part_id=MHC-BODY-01&planning_date=2026-12-14",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_m1, StatusCode::OK, "{m1}");
        let live_plo = m1["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("planned orders")
            .iter()
            .find(|p| p["part_id"] == "MHC-BODY-01" && p["plant"] == "P100")
            .expect("initial P100 transfer PLO");
        let live_plo_id = live_plo["id"].as_str().unwrap().to_string();
        assert_eq!(live_plo["qty"], "9");

        // Rescheduling live PLO with a smaller pegged slice quantity preserves the full 9-ea qty.
        let (st_r1, r1) = send_json(
            &app,
            Method::POST,
            "/api/v2/tenants/plo-resched-co/mrp/exceptions/execute",
            &planner_auth,
            Some(&json!({
                "company": "PR01",
                "planning_date": "2026-12-14",
                "exception_code": "06",
                "reference_id": live_plo_id,
                "action": "reschedule",
                "target_date": "2026-12-14",
                "quantity": "2"
            })),
        )
        .await;
        assert_eq!(st_r1, StatusCode::OK, "{r1}");
        assert_eq!(r1["data"]["planned_order"]["qty"], "9");
        assert_eq!(r1["data"]["planned_order"]["start_date"], "2026-12-14");
        let rescheduled_due = r1["data"]["planned_order"]["due_date"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            rescheduled_due.as_str() > "2026-12-14",
            "rescheduled due_date should advance past planning_date: {r1}"
        );

        // Re-executing reschedule or expedite on the stored firmed PLO with target=planning_date
        // keeps start_date clamped at planning_date.
        for repeat_action in ["reschedule", "expedite"] {
            let (st_rep, r_rep) = send_json(
                &app,
                Method::POST,
                "/api/v2/tenants/plo-resched-co/mrp/exceptions/execute",
                &planner_auth,
                Some(&json!({
                    "company": "PR01",
                    "planning_date": "2026-12-14",
                    "exception_code": "06",
                    "reference_id": live_plo_id,
                    "action": repeat_action,
                    "target_date": "2026-12-14",
                    "quantity": "3"
                })),
            )
            .await;
            assert_eq!(st_rep, StatusCode::OK, "{r_rep}");
            assert_eq!(r_rep["data"]["planned_order"]["qty"], "9");
            assert_eq!(r_rep["data"]["planned_order"]["start_date"], "2026-12-14");
            assert_eq!(r_rep["data"]["planned_order"]["due_date"], rescheduled_due);
        }

        // Next MD04 run credits the rescheduled firmed PLO without spawning a duplicate order.
        let (st_m2, m2) = send_json(
            &app,
            Method::GET,
            "/api/v2/tenants/plo-resched-co/mrp/md04?company=PR01&plant=P100&part_id=MHC-BODY-01&planning_date=2026-12-14",
            &planner_auth,
            None,
        )
        .await;
        assert_eq!(st_m2, StatusCode::OK, "{m2}");
        let p100_plos: Vec<&Value> = m2["data"]["mrp"]["planned_orders"]
            .as_array()
            .expect("planned orders after reschedule")
            .iter()
            .filter(|p| p["part_id"] == "MHC-BODY-01" && p["plant"] == "P100")
            .collect();
        assert_eq!(
            p100_plos.len(),
            1,
            "rescheduled firmed transfer should not spawn a duplicate order: {p100_plos:?}"
        );
        assert_eq!(p100_plos[0]["id"], live_plo_id);
        assert_eq!(p100_plos[0]["qty"], "9");
        assert_eq!(p100_plos[0]["start_date"], "2026-12-14");
        assert_eq!(p100_plos[0]["due_date"], rescheduled_due);
    }
}
