//! Production LLM-Era MCP Tools for CNC/Job Shop, Live v2 MRP II & Supply Chain, and Read-Only
//! SAP HANA Sandbox Introspection (`17` tools):
//!
//! **CNC & Job Shop (7 read-only tools):**
//! 1. `cnc_analyze_part`
//! 2. `cnc_analyze_gcode`
//! 3. `remnants_list`
//! 4. `quote_matrix_evaluate`
//! 5. `work_order_costing`
//! 6. `quality_coc_status`
//! 7. `eco_blast_radius`
//!
//! **MRP II & Supply Chain (3 read-only + 3 write-staging tools):**
//! 8. `mrp_md04`
//! 9. `mrp_md07`
//! 10. `mrp_pegging`
//! 11. `propose_mrp_reschedule` (OMDU `ReschedulePo` / `CancelPo` / `RescheduleWo`)
//! 12. `propose_stock_transfer` (`SOBSL=40`)
//! 13. `propose_bom_substitute` (with optional live 3D `bomcad-fit` clearance gate)
//!
//! **SAP HANA Sandbox Read-Only (4 read-only tools):**
//! 14. `hana_coverage`
//! 15. `hana_lineage`
//! 16. `hana_search_extensions`
//! 17. `hana_compare_source`

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use bomcad_copilots::{
    BomSubstitutePayload, CancelPoPayload, ProposalKind, ProposalPayload, ReschedulePoPayload,
    RescheduleWoPayload, StockTransferPayload,
};
use bomcad_ecm::{
    BlastRadiusInput, BlastRadiusOptions, Eco, EcoId, EcoReason, EcoStatus, Interchangeability,
    ManufacturingProcessKind, RevisionBomLine, SceneRef, WorkOrderOpSplit, compute_blast_radius,
};
use bomcad_erp_core::contracts::{VerificationCheck, WorkspaceArea};
use bomcad_erp_core::{
    BusinessCalendar, CompanyCode, Currency, EventFilter, EventStore, PartId, PlantId, Qty,
    Revision, Role, Unit, VendorId, WbsId,
};
use bomcad_io::LoadOptions;
use bomcad_ledger::{RemnantLedger, StockBucket, StockLedger, UnifiedStockPositionView};
use bomcad_master::{
    BomRecord, CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore,
    MrpLotSizing, MrpType as MasterMrpType, PlannedOrderKind as MasterPlannedOrderKind,
    PlannedOrderRecord, PlannedOrderStatus, PlanningStrategy as MasterPlanningStrategy,
    PlantMrpSettings, PlantRecord, PurchaseOrderRecord, PurchaseOrderStatus,
    PurchaseRequisitionRecord, PurchaseRequisitionStatus, RoutingRecord, SalesOrderRecord,
    SalesOrderStatus, SpecialProcurement, StoredEntity, WorkCenterRecord, WorkOrderRecord,
    WorkOrderStatus as MasterWorkOrderStatus,
};
use bomcad_mcp::ToolResult;
use bomcad_mrp::sap_extensions::{
    BatchExpiryRecord, DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
    SourceListEntry,
};
use bomcad_mrp::{
    ApsConfig, DemandSource, DependentReservation, IndependentDemand, LotSizingPolicy,
    LotSizingRule, MakeOrBuyV2, MrpOutput, MrpPartV2, MrpType, MrpV2Input, PlannedOrder,
    PlannedOrderKind, PlanningSegment, PlanningStrategy, PlantBomEdge, PlantPartKey,
    PmBreakdownOutage, ScheduledReceipt, SupplySource, build_md07_cockpit,
    filter_mrp_output_by_plant, run_mrp_v2, trace_supply_to_root_demands,
};
use bomcad_ops::{
    OpsEngine, QuotedCostBreakdown, Routing, RoutingId, RoutingOperation, WorkCenter,
    WorkCenterExtensions, WorkCenterId, WorkCenterKind, WorkOrder, WorkOrderId, WorkOrderStatus,
    compute_job_costing_sheet_with_breakdown,
};
use bomcad_platform_db::TenantDb;
use bomcad_print::nc_gcode::{NcAnalysisOptions, NcUnits, parse_nc_file, parse_nc_str};
use bomcad_procure::{PoLine, PoStatus, PurchaseOrder};
use bomcad_quality::QualityEngine;
use bomcad_query::cnc_analysis::{AlloyKind, DisplayUnits, StockAllowances, analyze_scene};
use bomcad_sales::{
    JobQuoteCostModelV2, OutsideProcessStep, SalesOrder, SalesOrderStatus as CoreSalesOrderStatus,
    evaluate_qty_break_matrix_v2,
};
use bomcad_sap_bridge::hana::{
    DEFAULT_CUSTOM_TABLE_INLINE_CAP, HanaCsvExportDirSource, HanaSandboxStore,
    SqliteHanaMirrorSource, TableMappingStatus,
};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::books_tools::{
    is_missing_master_table, opt_str, parse_decimal_val, parse_opt_date, parse_opt_decimal,
    parse_req_date, req_str, require_live_tenant_db_read, resolve_tenant_db_stage,
};
use crate::place::Place;
use crate::propose_tools::stage_canonical_proposal;
use crate::{Out, Tools};

// ============================================================================
// Shared Live v2 MRP II Hydration (used by mrp_* tools AND erp.rs live v2!)
// ============================================================================

pub(crate) struct HydratedMcpMrp {
    pub(crate) default_plant: PlantId,
    pub(crate) currency: Currency,
    pub(crate) mrp_v2: MrpV2Input,
    pub(crate) aps_config: Option<ApsConfig>,
    pub(crate) excluded_q_stock_count: usize,
    pub(crate) items_by_id: BTreeMap<PartId, ItemRecord>,
    pub(crate) master_pos: Vec<PurchaseOrderRecord>,
    pub(crate) plants: Vec<PlantRecord>,
}

fn list_all_master_stored_safe<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Out<Vec<StoredEntity<T>>> {
    let company_str = company.as_str().to_string();
    db.with_reader(|conn| {
        let mut all = Vec::new();
        let mut offset = 0usize;
        let page_size = 500usize;
        loop {
            let page = match MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company_str.clone()),
                    include_archived: false,
                    limit: Some(page_size),
                    offset,
                    ..Default::default()
                },
            ) {
                Ok(p) => p,
                Err(err) if is_missing_master_table(&err) => return Ok(Vec::new()),
                Err(err) => return Err(err),
            };
            let count = page.items.len();
            all.extend(page.items);
            if count < page_size || all.len() >= page.total as usize {
                break;
            }
            offset += page_size;
        }
        Ok(all)
    })
    .map_err(|e| {
        ToolResult::error(
            format!("failed reading MasterStore records: {e}"),
            "Verify workspace.sqlite integrity.",
        )
    })
}

fn list_all_master_safe<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> Out<Vec<T>> {
    Ok(list_all_master_stored_safe::<T>(db, company)?
        .into_iter()
        .map(|s| s.data)
        .collect())
}

fn pct_points_to_fraction(pct: Decimal) -> Decimal {
    if pct <= Decimal::ZERO {
        Decimal::ZERO
    } else if pct > Decimal::ONE {
        (pct / Decimal::from(100)).min(Decimal::new(99, 2))
    } else {
        pct
    }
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

fn map_master_strategy(st: MasterPlanningStrategy) -> PlanningStrategy {
    match st {
        MasterPlanningStrategy::MakeToStock10 => PlanningStrategy::Mts10,
        MasterPlanningStrategy::MakeToOrder20 => PlanningStrategy::Mto20,
        MasterPlanningStrategy::PlanningWithFinalAssembly40 => {
            PlanningStrategy::PlanningWithFinalAssembly40 {
                backward_days: 10,
                forward_days: 10,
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
    let make_or_buy = match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => match &settings.source_plant {
            Some(src) if src != plant => MakeOrBuyV2::Transfer {
                source_plant: src.clone(),
                transit_days: settings.lead_time_days,
            },
            _ => MakeOrBuyV2::Buy,
        },
        SpecialProcurement::Subcontract30 => MakeOrBuyV2::Buy,
        SpecialProcurement::Phantom50 => MakeOrBuyV2::Make,
        SpecialProcurement::None => match item.kind {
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
    };

    let (lot_sizing_rule, lot_sizing_policy) = map_master_lot_sizing(settings);
    let mut part = MrpPartV2::new(
        item.id.clone(),
        plant.clone(),
        make_or_buy,
        settings.lead_time_days,
        item.standard_unit_cost_6dp,
    );
    part.safety_stock = settings.safety_stock.max(Decimal::ZERO);
    part.lot_sizing = lot_sizing_rule;
    part.lot_sizing_policy = Some(lot_sizing_policy);
    part.rounding_value = settings.rounding_value.filter(|v| *v > Decimal::ZERO);
    part.mrp_type = map_master_mrp_type(settings.mrp_type, settings);
    part.mrp_controller = (!settings.mrp_controller.trim().is_empty())
        .then(|| settings.mrp_controller.trim().to_string());
    part.planning_strategy = map_master_strategy(settings.planning_strategy);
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

fn parse_iso_date_opt(raw: Option<&str>) -> Option<NaiveDate> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
}

fn parse_quota_items_from_payload(payload_json: &str) -> Vec<QuotaArrangementItem> {
    let Ok(val) = serde_json::from_str::<Value>(payload_json) else {
        return Vec::new();
    };
    if let Ok(qa) = serde_json::from_value::<QuotaArrangement>(val.clone()) {
        return qa.items;
    }
    let Some(arr) = val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
    else {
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
        let Some(pct_v) = item.get("quota_pct").or_else(|| item.get("pct")) else {
            continue;
        };
        let Ok(quota_pct) = parse_decimal_val(pct_v, "quota_pct") else {
            continue;
        };
        let item_no = item
            .get("item_no")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or((idx + 1) as u32);
        let allocated = item
            .get("quota_allocated_qty")
            .and_then(|v| parse_decimal_val(v, "quota_allocated_qty").ok())
            .unwrap_or(Decimal::ZERO);
        let base = item
            .get("quota_base_qty")
            .and_then(|v| parse_decimal_val(v, "quota_base_qty").ok())
            .unwrap_or(Decimal::ZERO);
        items.push(QuotaArrangementItem {
            item_no,
            vendor_id: vendor_id.to_string(),
            quota_pct,
            quota_allocated_qty: allocated,
            quota_base_qty: base,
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

fn load_pm_outages_safe(
    db: &TenantDb,
    company: &CompanyCode,
    planning_date: NaiveDate,
    wc_effective_caps: &BTreeMap<String, u32>,
) -> Vec<PmBreakdownOutage> {
    let Ok(rows) = db.query_pm_outages(company, None, true) else {
        return Vec::new();
    };
    let mut outages = Vec::new();
    for row in rows {
        if !row.active {
            continue;
        }
        let payload: Value = serde_json::from_str(&row.payload_json).unwrap_or(Value::Null);
        let inner = payload.get("order").unwrap_or(&payload);
        let start_dt = parse_iso_date_opt(
            inner
                .get("scheduled_start")
                .or_else(|| inner.get("start_date"))
                .and_then(Value::as_str),
        )
        .or_else(|| parse_iso_date_opt(Some(&row.start_date)))
        .unwrap_or(planning_date);

        let est_dt_min = inner
            .get("estimated_downtime_minutes")
            .or_else(|| inner.get("downtime_minutes"))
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

        let end_dt = parse_iso_date_opt(
            inner
                .get("scheduled_end")
                .or_else(|| inner.get("end_date"))
                .and_then(Value::as_str),
        )
        .unwrap_or_else(|| start_dt + Duration::days(i64::from(est_dt_min.unwrap_or(0) / 1_440)));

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
        let wc_id = WorkCenterId::new(raw_wc);
        let wc_cap = wc_effective_caps
            .get(wc_id.0.as_str())
            .copied()
            .unwrap_or(480)
            .max(1);
        let share = match est_dt_min {
            Some(dt) if dt > 0 && dt < wc_cap => {
                (Decimal::from(dt) / Decimal::from(wc_cap)).min(Decimal::ONE)
            }
            _ => Decimal::ONE,
        };
        outages.push(PmBreakdownOutage {
            order_id: row.outage_id,
            equipment_id: row.equipment_id,
            work_center_id: wc_id,
            plant: (!row.plant.trim().is_empty()).then(|| PlantId::new(&row.plant)),
            start_date: start_dt.max(planning_date),
            end_date: end_dt,
            capacity_share: share,
            reduced_capacity_minutes: None,
            is_breakdown: inner.get("kind").and_then(Value::as_str).unwrap_or("breakdown")
                == "breakdown",
            reason: inner
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("PM outage")
                .to_string(),
        });
    }
    outages
}

/// Hydrates a complete live v2 [`MrpV2Input`] + [`ApsConfig`] directly from `TenantDb`
/// (`MasterStore`, `StockLedger`, `proj_stock_positions`, `proj_stos`, `mrp_pirs`,
/// `mrp_source_lists`, `mrp_quota_arrangements`, `proj_pm_outages`, `OpsEngine`, `PurchaseOrder`,
/// and `SalesOrder`).
pub(crate) fn hydrate_live_mrp_v2(
    db: &TenantDb,
    company: &CompanyCode,
    requested_plant: Option<&str>,
    planning_date: NaiveDate,
    store_override: Option<&dyn EventStore>,
) -> Out<HydratedMcpMrp> {
    let store: &dyn EventStore = store_override.unwrap_or(db);
    let plan_year = planning_date.year();

    let company_rec = db
        .with_reader(|conn| match MasterStore::get::<CompanyRecord>(conn, company.as_str()) {
            Ok(v) => Ok(v.map(|s| s.data)),
            Err(err) if is_missing_master_table(&err) => Ok(None),
            Err(err) => Err(err),
        })
        .unwrap_or(None);
    let currency = company_rec
        .as_ref()
        .map(|c| c.base_currency)
        .unwrap_or(Currency::USD);

    let plants = list_all_master_safe::<PlantRecord>(db, company)?;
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

    let items = list_all_master_safe::<ItemRecord>(db, company)?;
    let boms = list_all_master_safe::<BomRecord>(db, company)?;
    let master_sos = list_all_master_safe::<SalesOrderRecord>(db, company)?;
    let master_pos_stored = list_all_master_stored_safe::<PurchaseOrderRecord>(db, company)?;
    let master_wos_stored = list_all_master_stored_safe::<WorkOrderRecord>(db, company)?;
    let master_prs = list_all_master_safe::<PurchaseRequisitionRecord>(db, company)?;
    let master_plos = list_all_master_safe::<PlannedOrderRecord>(db, company)?;
    let master_wcs = list_all_master_safe::<WorkCenterRecord>(db, company)?;
    let master_routings = list_all_master_safe::<RoutingRecord>(db, company)?;

    let master_pos: Vec<PurchaseOrderRecord> =
        master_pos_stored.iter().map(|s| s.data.clone()).collect();

    let mut mrp_v2 = MrpV2Input::new(planning_date, default_calendar.clone());
    mrp_v2.isolate_wbs_segments = true;
    mrp_v2.plant_calendars = plant_calendars;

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
                    mrp_v2.date_effective_bom.push(DateEffectiveBomEdge {
                        plant: bom.plant_id.clone(),
                        parent: bom.parent_item_id.clone(),
                        child: line.component_item_id.clone(),
                        item_no: Some(format!("{:04}", (idx + 1) * 10)),
                        qty_per: effective_qty,
                        scrap_rate,
                        valid_from: line.effective_from.or(bom.valid_from),
                        valid_to: line.effective_to.or(bom.valid_to),
                        is_phantom: line.is_phantom,
                        alt_item_group: line
                            .alt_group
                            .as_deref()
                            .map(str::trim)
                            .filter(|g| !g.is_empty())
                            .map(ToOwned::to_owned),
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

    // 2. Items + plant MRP 1-4 parameters.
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

    // 3. Live StockLedger + batch `vfdat` across Unrestricted / Q / E / O / InTransit.
    let ledger = StockLedger::project(store, company).map_err(|e| {
        ToolResult::error(
            format!("failed projecting StockLedger for {company}: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    let mut proj_vfdat_map: BTreeMap<(PlantId, PartId, String), NaiveDate> = BTreeMap::new();
    if let Ok(proj_rows) = db.query_stock_positions(company, None, None) {
        for r in proj_rows {
            if let Some(vfdat) = parse_iso_date_opt(r.vfdat.as_deref()) {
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
                let vfdat = proj_vfdat_map
                    .get(&(pos.key.plant.clone(), pos.key.part_id.clone(), lot_str.clone()))
                    .copied();
                if vfdat.is_some() {
                    nodes_with_vfdat.insert(node.clone());
                }
                unrestricted_batch_candidates
                    .entry(node)
                    .or_default()
                    .push(BatchExpiryRecord {
                        part_id: pos.key.part_id.clone(),
                        plant: pos.key.plant.clone(),
                        storage_location: pos.key.storage_location.as_str().to_string(),
                        batch_id: if !lot_str.is_empty() {
                            lot_str
                        } else {
                            format!("UNLOT-{}", pos.key.storage_location.as_str())
                        },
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
    for node in nodes_with_vfdat {
        if let Some(batches) = unrestricted_batch_candidates.remove(&node) {
            mrp_v2.batch_stock.extend(batches);
        }
    }

    // 4. Open Purchase Orders (`EventStore po.*` merged with `MasterStore PurchaseOrderRecord`).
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
        .unwrap_or_default();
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
                || !matches!(po.status, PoStatus::Approved | PoStatus::PartiallyReceived)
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
                    master_stored
                        .and_then(|m| m.data.expected_date)
                        .or(line.expected_delivery)
                        .unwrap_or(planning_date)
                } else {
                    line.expected_delivery
                        .or_else(|| master_stored.and_then(|m| m.data.expected_date))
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
        if seen_po_ids.contains(&po.id)
            || !matches!(
                po.status,
                PurchaseOrderStatus::Issued | PurchaseOrderStatus::PartiallyReceived
            )
        {
            continue;
        }
        for line in &po.lines {
            let open_qty = (line.qty_ordered - line.qty_received).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            mrp_v2.scheduled_receipts.push(ScheduledReceipt {
                id: format!("{}-L{}", po.id, line.line_no),
                part_id: line.item_id.clone(),
                plant: po.plant_id.clone(),
                source: SupplySource::PurchaseOrder,
                due_date: po.expected_date.unwrap_or(planning_date),
                qty: open_qty,
            });
        }
    }

    // 5. Open Purchase Requisitions.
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

    // 6. Open Stock Transfer Orders (`proj_stos`).
    if let Ok(sto_rows) = db.list_stos(company, None, None) {
        for sto in &sto_rows {
            let st_lower = sto.status.trim().to_ascii_lowercase();
            if matches!(st_lower.as_str(), "received" | "closed" | "cancelled") {
                continue;
            }
            let qty_ordered = sto.qty_ordered_str.trim().parse::<Decimal>().unwrap_or(Decimal::ZERO);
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
            let part_id = PartId::new(&sto.part_id);
            let recv_plant = PlantId::new(&sto.receiving_plant);
            let sup_plant = PlantId::new(&sto.supplying_plant);
            let due_date = parse_iso_date_opt(sto.due_date.as_deref()).unwrap_or(planning_date);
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
            if qty_in_transit > Decimal::ZERO
                && let Some(it_qty) = mrp_v2
                    .in_transit_stock
                    .get_mut(&(part_id.clone(), recv_plant.clone()))
            {
                *it_qty = (*it_qty - qty_in_transit).max(Decimal::ZERO);
            }
            let unshipped = (qty_ordered - qty_in_transit - qty_received).max(Decimal::ZERO);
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
    }
    mrp_v2.in_transit_stock.retain(|_, q| *q > Decimal::ZERO);

    // 7. Open Work Orders (`OpsEngine` + `MasterStore WorkOrderRecord`) + RESB reservations.
    let mut ops_replay = OpsEngine::new("mcp-mrp-hydrate");
    let _ = ops_replay.replay_orders_from_store(store, Some(company));
    let master_wo_by_id: BTreeMap<String, &StoredEntity<WorkOrderRecord>> = master_wos_stored
        .iter()
        .map(|s| (s.data.id.clone(), s))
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
        let open_qty = ops_replay.remaining_good_qty_to_deliver(wo_id_key);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let wo_segment = if let Some(ref wbs) = wo
            .wbs_id
            .as_ref()
            .or_else(|| master_stored.and_then(|m| m.data.wbs_id.as_ref()))
        {
            PlanningSegment::ProjectWbs(wbs.as_str().to_string())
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
            due_date: wo.planned_due,
            qty: open_qty,
        });
        for res in &wo.reservations {
            let open_res = res.remaining_qty();
            if open_res > Decimal::ZERO {
                mrp_v2.wo_reservations.push(DependentReservation {
                    reservation_id: format!("RES-{}-{}", wo.id.0, res.part_id.0),
                    work_order_id: wo.id.0.clone(),
                    part_id: res.part_id.clone(),
                    plant: wo.plant.clone(),
                    segment: wo_segment.clone(),
                    required_date: wo.planned_start,
                    open_qty: open_res,
                });
            }
        }
        open_work_orders.push(wo.clone());
    }
    for stored_wo in &master_wos_stored {
        let wo = &stored_wo.data;
        if seen_wo_ids.contains(&wo.id)
            || !matches!(
                wo.status,
                MasterWorkOrderStatus::Planned
                    | MasterWorkOrderStatus::Released
                    | MasterWorkOrderStatus::InProgress
            )
        {
            continue;
        }
        let open_qty =
            (wo.qty_ordered - wo.qty_completed - wo.qty_scrapped + wo.qty_remake).max(Decimal::ZERO);
        if open_qty <= Decimal::ZERO {
            continue;
        }
        let wo_segment = if let Some(ref wbs) = wo.wbs_id {
            PlanningSegment::ProjectWbs(wbs.as_str().to_string())
        } else {
            PlanningSegment::PlantUnrestricted
        };
        if !wo_segment.is_unrestricted() {
            mrp_v2
                .receipt_segments
                .insert(wo.id.clone(), wo_segment);
        }
        mrp_v2.scheduled_receipts.push(ScheduledReceipt {
            id: wo.id.clone(),
            part_id: wo.item_id.clone(),
            plant: wo.plant_id.clone(),
            source: SupplySource::WorkOrder,
            due_date: wo.due_date,
            qty: open_qty,
        });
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

    // 8. Open Sales Orders (`EventStore so.*` + `MasterStore SalesOrderRecord`).
    let mut seen_so_ids: BTreeSet<String> = BTreeSet::new();
    let so_events = store
        .query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("so".to_string()),
            ..Default::default()
        })
        .unwrap_or_default();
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
                        id: format!("{}-L{}", so.id, line.line_no),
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
        if seen_so_ids.contains(&so.id)
            || matches!(
                so.status,
                SalesOrderStatus::Cancelled
                    | SalesOrderStatus::Closed
                    | SalesOrderStatus::Shipped
                    | SalesOrderStatus::Invoiced
            )
        {
            continue;
        }
        for line in &so.lines {
            let open_qty = (line.qty_ordered - line.qty_shipped).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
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
                id: format!("{}-L{}", so.id, line.line_no),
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

    // 9. PIRs, Source Lists, Quota Arrangements, and Firmed PLOs.
    if let Ok(pir_rows) = db.list_mrp_pirs(company, None, None) {
        for pir in pir_rows {
            if !pir.active {
                continue;
            }
            let qty = pir.qty_str.trim().parse::<Decimal>().unwrap_or(Decimal::ZERO);
            let consumed = pir
                .consumed_qty_str
                .trim()
                .parse::<Decimal>()
                .unwrap_or(Decimal::ZERO);
            let open_qty = (qty - consumed).max(Decimal::ZERO);
            if open_qty <= Decimal::ZERO {
                continue;
            }
            let Some(period_date) = parse_iso_date_opt(Some(&pir.period_date)) else {
                continue;
            };
            let part_id = PartId::new(&pir.part_id);
            let plant_id = PlantId::new(&pir.plant);
            let mode = pir.consumption_mode.trim().to_ascii_lowercase();
            let bwd = if mode == "forward" || mode == "forward_only" {
                0
            } else {
                i64::from(pir.bwd_days)
            };
            let fwd = if mode == "backward" || mode == "backward_only" {
                0
            } else {
                i64::from(pir.fwd_days)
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
    }

    if let Ok(source_list_rows) = db.list_mrp_source_lists(company, None, None) {
        for sl in source_list_rows {
            mrp_v2.source_list.push(SourceListEntry {
                part_id: PartId::new(&sl.part_id),
                plant: PlantId::new(&sl.plant),
                vendor_id: sl.vendor_id,
                valid_from: parse_iso_date_opt(Some(&sl.valid_from)),
                valid_to: parse_iso_date_opt(Some(&sl.valid_to)),
                is_fixed: sl.fixed_vendor,
                is_blocked: sl.blocked,
                mrp_relevant: Some("1".to_string()),
                block_reason: None,
            });
        }
    }

    if let Ok(quota_rows) = db.list_mrp_quota_arrangements(company, None, None) {
        for qr in quota_rows {
            let items = parse_quota_items_from_payload(&qr.payload_json);
            if !items.is_empty() {
                mrp_v2.quota_arrangements.push(QuotaArrangement {
                    quota_number: qr.id,
                    part_id: PartId::new(&qr.part_id),
                    plant: PlantId::new(&qr.plant),
                    valid_from: parse_iso_date_opt(Some(&qr.valid_from)),
                    valid_to: parse_iso_date_opt(Some(&qr.valid_to)),
                    items,
                });
            }
        }
    }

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

    // 10. WorkCenters + Routings + PM outages -> ApsConfig.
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
        wc_effective_caps.insert(
            wc.id.clone(),
            ext.effective_daily_capacity_minutes(ops_wc.daily_capacity_minutes),
        );
        known_wc_ids.insert(wc.id.clone());
        wc_ext_map.insert(wc.id.clone(), ext);
        ops_wcs.push(ops_wc);
    }
    let pm_outages = load_pm_outages_safe(db, company, planning_date, &wc_effective_caps);
    let aps_config = if !ops_wcs.is_empty() || !master_routings.is_empty() {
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
            .with_pm_outages(pm_outages);
        for (wc_id, ext) in wc_ext_map {
            cfg.set_wc_extensions(wc_id, ext);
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

    Ok(HydratedMcpMrp {
        default_plant,
        currency,
        mrp_v2,
        aps_config,
        excluded_q_stock_count,
        items_by_id,
        master_pos,
        plants,
    })
}

pub(crate) fn run_live_mrp_v2(
    hydrated: &HydratedMcpMrp,
    plant_filter: Option<&str>,
) -> Out<MrpOutput> {
    let raw = run_mrp_v2(&hydrated.mrp_v2).map_err(|e| {
        ToolResult::error(
            format!("MRP II explosion failed: {e}"),
            "Check BOM cycles or part master MRP settings.",
        )
    })?;
    if let Some(pl) = plant_filter.map(str::trim).filter(|s| !s.is_empty()) {
        Ok(filter_mrp_output_by_plant(&raw, &PlantId::new(pl)))
    } else {
        Ok(raw)
    }
}

fn check_existing_path(tools: &Tools, path: PathBuf) -> Out<PathBuf> {
    tools
        .folders
        .check(&path)
        .map_err(|next| ToolResult::error(format!("bomcad cannot read {}.", path.display()), next))?;
    Ok(path)
}

fn check_abs_path(tools: &Tools, raw: &str, field: &str) -> Out<PathBuf> {
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(ToolResult::error(
            format!("{field} must be an absolute path, not {raw:?}"),
            "Pass the full absolute path to the file or directory.",
        ));
    }
    check_existing_path(tools, path)
}

// ============================================================================
// 1. cnc_analyze_part
// ============================================================================

pub(crate) fn cnc_analyze_part(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let scene_path: PathBuf = if let Some(raw_scene) = opt_str(arguments, "scene") {
        let checked = check_abs_path(tools, raw_scene, "scene")?;
        checked.canonicalize().unwrap_or(checked)
    } else if let Some(project_dir) = opt_str(arguments, "project") {
        let root = check_abs_path(tools, project_dir, "project")?;
        if let Some(model_name) = opt_str(arguments, "model") {
            let direct = root.join(model_name);
            if direct.is_file() {
                check_existing_path(tools, direct)?
            } else {
                // Scan top-level and `models/` for matching basename.
                let mut found = None;
                for dir in [root.clone(), root.join("models"), root.join("cad")] {
                    if let Ok(entries) = std::fs::read_dir(&dir) {
                        for ent in entries.flatten() {
                            let p = ent.path();
                            if p.is_file() {
                                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                                if fname.eq_ignore_ascii_case(model_name)
                                    || stem.eq_ignore_ascii_case(model_name)
                                {
                                    found = Some(p);
                                    break;
                                }
                            }
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                let p = found.ok_or_else(|| {
                    ToolResult::error(
                        format!("could not find model '{model_name}' inside '{}'", root.display()),
                        "Pass the full absolute `scene` file path (.step/.stp/.stl/.3mf/.glb/.mesh) or check the model filename.",
                    )
                })?;
                check_existing_path(tools, p)?
            }
        } else {
            return Err(ToolResult::error(
                "missing `scene` file path (or `project` + `model`)",
                "Pass `scene` as an absolute path to a .step, .stp, .stl, .3mf, .glb, or .mesh CAD file.",
            ));
        }
    } else {
        return Err(ToolResult::error(
            "missing `scene` file path (or `project` + `model`)",
            "Pass `scene` as an absolute path to a .step, .stp, .stl, .3mf, .glb, or .mesh CAD file.",
        ));
    };

    let display_units = opt_str(arguments, "display_units")
        .and_then(DisplayUnits::parse)
        .unwrap_or(DisplayUnits::In);

    let mut allowances = StockAllowances::default();
    if let Some(v) = arguments.get("facing_per_side_mm").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        allowances.facing_per_side_mm = v;
    }
    if let Some(v) = arguments.get("saw_kerf_mm").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        allowances.saw_kerf_mm = v;
    }
    if let Some(v) = arguments.get("workholding_grip_mm").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        allowances.workholding_grip_mm = v;
    }
    if let Some(b) = arguments
        .get("round_to_standard_imperial_stock")
        .and_then(Value::as_bool)
    {
        allowances.round_to_standard_imperial_stock = b;
    }

    let selected_alloy = match opt_str(arguments, "alloy") {
        Some(raw) => Some(AlloyKind::parse(raw).ok_or_else(|| {
            ToolResult::error(
                format!("unsupported alloy '{raw}'"),
                "Try one of: 6061-T6, 7075-T6, 2024-T3, 304, 316L, 17-4PH, 1018, 4140, Ti-6Al-4V, C360, Delrin, Inconel 718.",
            )
        })?),
        None => None,
    };

    let scene = bomcad_io::load(&scene_path, &LoadOptions::default()).map_err(|e| {
        ToolResult::error(
            format!("failed loading 3D CAD file '{}': {e}", scene_path.display()),
            "Check that the file exists and is a valid .step, .stp, .stl, .3mf, .glb, .obj, or .mesh file.",
        )
    })?;

    let analysis = analyze_scene(&scene, display_units, &allowances);

    let alloy_summary = selected_alloy.map(|kind| {
        let preset = kind.preset();
        let lathe_cycles: Vec<Value> = analysis
            .solids
            .iter()
            .filter(|s| s.lathe_turning.is_rotational)
            .map(|s| {
                let la = &s.lathe_turning;
                json!({
                    "solid": s.name,
                    "is_rotational": la.is_rotational,
                    "finished_od_mm": la.finished_od_mm,
                    "finished_length_mm": la.finished_length_mm,
                    "recommended_bar_od_in": la.recommended_bar_od_in,
                    "recommended_cut_length_in": la.recommended_cut_length_in,
                    "requires_live_tooling": la.requires_live_tooling,
                    "estimated_lathe_cycle_minutes": la.cycle_minutes_for_alloy(kind),
                })
            })
            .collect();
        json!({
            "alloy": preset,
            "total_part_mass_kg": kind.mass_kg(analysis.total_volume_mm3),
            "total_part_mass_lb": kind.mass_lb(analysis.total_volume_mm3),
            "lathe_cycle_estimates": lathe_cycles,
        })
    });

    Ok(ToolResult::Json(json!({
        "scene_path": scene_path.display().to_string(),
        "allowances": allowances,
        "selected_alloy": alloy_summary,
        "analysis": analysis,
    })))
}

// ============================================================================
// 2. cnc_analyze_gcode
// ============================================================================

pub(crate) fn cnc_analyze_gcode(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let mut options = NcAnalysisOptions::default();
    if let Some(v) = arguments.get("rapid_rate_mm_per_min").and_then(Value::as_f64)
        && v.is_finite()
        && v > 0.0
    {
        options.rapid_rate_mm_per_min = v;
    }
    if let Some(v) = arguments.get("tool_change_seconds").and_then(Value::as_f64)
        && v.is_finite()
        && v >= 0.0
    {
        options.tool_change_seconds = v;
    }
    if let Some(v) = arguments
        .get("fallback_feed_mm_per_min")
        .and_then(Value::as_f64)
        && v.is_finite()
        && v > 0.0
    {
        options.fallback_feed_mm_per_min = v;
    }
    if let Some(u) = opt_str(arguments, "default_units") {
        options.default_units = match u.trim().to_ascii_lowercase().as_str() {
            "mm" | "metric" | "millimeter" | "millimetre" => NcUnits::Millimetre,
            _ => NcUnits::Inch,
        };
    }

    let (source_label, analysis) = if let Some(path_str) = opt_str(arguments, "path") {
        let checked = check_abs_path(tools, path_str, "path")?;
        let parsed = parse_nc_file(&checked, &options).map_err(|e| {
            ToolResult::error(
                format!("failed parsing NC G-code file '{}': {e}", checked.display()),
                "Ensure the file is a valid Fanuc/Haas/Mazak/Siemens .nc/.tap/.gcode/.ngc program.",
            )
        })?;
        (checked.display().to_string(), parsed)
    } else if let Some(gcode) = opt_str(arguments, "gcode") {
        let parsed = parse_nc_str(gcode, &options).map_err(|e| {
            ToolResult::error(
                format!("failed parsing inline NC G-code: {e}"),
                "Provide valid G-code program text.",
            )
        })?;
        ("<inline>".to_string(), parsed)
    } else {
        return Err(ToolResult::error(
            "missing `path` or `gcode`",
            "Pass either `path` (absolute path to a .nc/.tap/.gcode file) or inline `gcode` text.",
        ));
    };

    let cad_staleness = if let Some(cad_path_str) = opt_str(arguments, "cad_path") {
        let checked_cad = check_abs_path(tools, cad_path_str, "cad_path")?;
        let check = analysis
            .check_cad_file_staleness(&checked_cad)
            .map_err(|e| {
                ToolResult::error(
                    format!("failed hashing CAD file '{}': {e}", checked_cad.display()),
                    "Verify the CAD file path is readable.",
                )
            })?;
        Some(serde_json::to_value(check).unwrap_or(Value::Null))
    } else {
        opt_str(arguments, "expected_cad_sha256")
            .map(|sha| serde_json::to_value(analysis.check_cad_staleness(sha)).unwrap_or(Value::Null))
    };

    Ok(ToolResult::Json(json!({
        "source": source_label,
        "options": options,
        "cad_staleness": cad_staleness,
        "analysis": analysis,
    })))
}

// ============================================================================
// 3. remnants_list
// ============================================================================

pub(crate) fn remnants_list(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let part_filter = opt_str(arguments, "part_id");
    let alloy_filter = opt_str(arguments, "alloy");
    let status_filter = opt_str(arguments, "status");
    let min_length_in = parse_opt_decimal(arguments, "min_length_in")?;
    let dfars_only = arguments
        .get("dfars_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(100);

    let ledger_store: &dyn EventStore = match &resolved.books_ws {
        Some(ws) => ws.store(),
        None => resolved.db.as_ref(),
    };

    let remnant_ledger =
        RemnantLedger::project_from_store(ledger_store, &resolved.company).map_err(|e| {
            ToolResult::error(
                format!("failed projecting RemnantLedger: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;
    let stock_ledger =
        StockLedger::project(ledger_store, &resolved.company).map_err(|e| {
            ToolResult::error(
                format!("failed projecting StockLedger: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let mut remnants = Vec::new();
    let mut total_remaining_value = Decimal::ZERO;
    let mut dfars_compliant_count = 0usize;

    for r in remnant_ledger.all() {
        if let Some(pf) = part_filter
            && !r.part_id.as_str().eq_ignore_ascii_case(pf)
        {
            continue;
        }
        if let Some(af) = alloy_filter
            && !r.alloy.to_ascii_lowercase().contains(&af.to_ascii_lowercase())
        {
            continue;
        }
        let status_str = serde_json::to_value(r.status)
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| format!("{:?}", r.status).to_ascii_lowercase());
        if let Some(sf) = status_filter
            && !status_str.eq_ignore_ascii_case(sf)
        {
            continue;
        }
        if let Some(min_len) = min_length_in
            && r.remaining_length_in < min_len
        {
            continue;
        }
        let is_dfars = r.is_dfars_compliant();
        if dfars_only && !is_dfars {
            continue;
        }
        if is_dfars {
            dfars_compliant_count += 1;
        }
        total_remaining_value += r.remaining_value;
        remnants.push(json!({
            "remnant_id": r.remnant_id,
            "part_id": r.part_id.as_str(),
            "plant": r.plant.as_str(),
            "alloy": r.alloy,
            "cross_section": r.cross_section,
            "original_length_in": r.original_length_in.normalize().to_string(),
            "remaining_length_in": r.remaining_length_in.normalize().to_string(),
            "min_usable_length_in": r.min_usable_length_in.normalize().to_string(),
            "saw_kerf_in": r.saw_kerf_in.normalize().to_string(),
            "unit_cost_per_in": r.unit_cost_per_in.normalize().to_string(),
            "remaining_value": format!("{:.2}", r.remaining_value),
            "currency": r.currency.as_str(),
            "heat_number": r.heat_number,
            "dfars_melt_country": r.dfars_melt_country,
            "dfars_compliant": is_dfars,
            "mtr_attachment_id": r.mtr_attachment_id,
            "lot_id": r.lot_id.as_ref().map(|l| l.0.as_str()),
            "rack_location": r.rack_location,
            "status": status_str,
        }));
    }
    let total_matched = remnants.len();
    remnants.truncate(limit);

    let unified_remnant_count = stock_ledger
        .unified_stock_positions()
        .into_iter()
        .filter(|u| matches!(u, UnifiedStockPositionView::BarRemnant { .. }))
        .count();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "total_matched": total_matched,
        "returned": remnants.len(),
        "dfars_compliant_count": dfars_compliant_count,
        "total_remaining_value": format!("{:.2}", total_remaining_value),
        "unified_bar_remnant_positions": unified_remnant_count,
        "remnants": remnants,
    })))
}

// ============================================================================
// 4. quote_matrix_evaluate
// ============================================================================

pub(crate) fn quote_matrix_evaluate(
    _tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let part_id = req_str(arguments, "part_id")?;
    let revision = opt_str(arguments, "revision").unwrap_or("A");
    let currency = Currency::new(opt_str(arguments, "currency").unwrap_or("USD")).map_err(|e| {
        ToolResult::error(
            format!("invalid currency: {e}"),
            "Use a 3-letter ISO currency code such as \"USD\".",
        )
    })?;

    let req_dec = |key: &str| -> Out<Decimal> {
        let v = arguments.get(key).ok_or_else(|| {
            ToolResult::error(
                format!("missing required numeric field `{key}`"),
                format!("Pass `{key}` as a number or decimal string."),
            )
        })?;
        parse_decimal_val(v, key)
    };
    let opt_dec_zero = |key: &str| -> Out<Decimal> {
        Ok(parse_opt_decimal(arguments, key)?.unwrap_or(Decimal::ZERO))
    };

    let qtys_arr = arguments
        .get("qtys")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            ToolResult::error(
                "missing or empty `qtys` array",
                "Pass quantity break tiers such as `[5, 25, 100, 500]`.",
            )
        })?;
    let mut qtys: Vec<u32> = Vec::with_capacity(qtys_arr.len());
    for (idx, qv) in qtys_arr.iter().enumerate() {
        let n = qv
            .as_u64()
            .and_then(|u| u32::try_from(u).ok())
            .filter(|&u| u > 0)
            .ok_or_else(|| {
                ToolResult::error(
                    format!("qtys[{idx}] must be a positive integer"),
                    "Pass positive integer quantities such as `[10, 50, 250]`.",
                )
            })?;
        qtys.push(n);
    }

    let mut extra_outside_processes = Vec::new();
    if let Some(arr) = arguments
        .get("extra_outside_processes")
        .and_then(Value::as_array)
    {
        for (idx, raw) in arr.iter().enumerate() {
            let Some(obj) = raw.as_object() else {
                return Err(ToolResult::error(
                    format!("extra_outside_processes[{idx}] must be an object"),
                    "Provide `{ name, min_lot_charge, per_pc_rate, lead_days? }`.",
                ));
            };
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ToolResult::error(
                        format!("extra_outside_processes[{idx}] missing `name`"),
                        "Provide the outside process name (e.g. \"Heat Treat H900\").",
                    )
                })?;
            let min_lot = obj
                .get("min_lot_charge")
                .map(|v| parse_decimal_val(v, &format!("extra_outside_processes[{idx}].min_lot_charge")))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let per_pc = obj
                .get("per_pc_rate")
                .map(|v| parse_decimal_val(v, &format!("extra_outside_processes[{idx}].per_pc_rate")))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let lead_days = obj
                .get("lead_days")
                .and_then(Value::as_u64)
                .map(|d| d as u32)
                .unwrap_or(0);
            extra_outside_processes.push(OutsideProcessStep {
                name: name.to_string(),
                min_lot_charge: min_lot,
                per_pc_rate: per_pc,
                lead_days,
            });
        }
    }

    let raw_scrap = opt_dec_zero("material_scrap_factor")?;
    let material_scrap_factor = if raw_scrap > Decimal::ONE {
        raw_scrap / Decimal::from(100)
    } else {
        raw_scrap
    };

    let model = JobQuoteCostModelV2 {
        part_id: PartId::new(part_id),
        revision: Revision::new(revision),
        currency,
        material_per_pc_with_kerf: req_dec("material_per_pc_with_kerf")?,
        setup_hours: opt_dec_zero("setup_hours")?,
        setup_rate_per_hr: opt_dec_zero("setup_rate_per_hr")?,
        cam_nre_flat: opt_dec_zero("cam_nre_flat")?,
        fai_nre_flat: opt_dec_zero("fai_nre_flat")?,
        cycle_minutes_per_pc: opt_dec_zero("cycle_minutes_per_pc")?,
        machine_rate_per_hr: opt_dec_zero("machine_rate_per_hr")?,
        unattended_spindle_minutes_per_pc: opt_dec_zero("unattended_spindle_minutes_per_pc")?,
        unattended_spindle_rate_per_hr: opt_dec_zero("unattended_spindle_rate_per_hr")?,
        tooling_cost_per_part: opt_dec_zero("tooling_cost_per_part")?,
        outside_process_min_lot_charge: opt_dec_zero("outside_process_min_lot_charge")?,
        outside_process_per_pc: opt_dec_zero("outside_process_per_pc")?,
        extra_outside_processes,
        material_scrap_factor,
        target_margin_pct: req_dec("target_margin_pct")?,
        lead_days_base: arguments
            .get("lead_days_base")
            .and_then(Value::as_u64)
            .map(|d| d as u32)
            .unwrap_or(10),
    };

    let matrix = evaluate_qty_break_matrix_v2(&model, &qtys).map_err(|e| {
        ToolResult::error(
            format!("quote matrix evaluation failed: {e}"),
            "Verify target_margin_pct is in [0, 100), scrap factor in [0, 1), and all rates are non-negative.",
        )
    })?;

    Ok(ToolResult::Json(
        serde_json::to_value(matrix).unwrap_or(Value::Null),
    ))
}

// ============================================================================
// 5. work_order_costing
// ============================================================================

pub(crate) fn work_order_costing(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let work_order_id = req_str(arguments, "work_order_id")?;
    let quoted_revenue = parse_opt_decimal(arguments, "quoted_revenue")?;
    let quoted_cost_total = parse_opt_decimal(arguments, "quoted_cost_total")?;

    let quoted_breakdown = if let Some(b_obj) = arguments
        .get("quoted_breakdown")
        .and_then(Value::as_object)
    {
        let get_b = |k: &str| -> Out<Decimal> {
            match b_obj.get(k) {
                None | Some(Value::Null) => Ok(Decimal::ZERO),
                Some(v) => parse_decimal_val(v, &format!("quoted_breakdown.{k}")),
            }
        };
        Some(QuotedCostBreakdown {
            material: get_b("material")?,
            labor: get_b("labor")?,
            machine_overhead: get_b("machine_overhead")?,
            outside_process: get_b("outside_process")?,
            scrap: get_b("scrap")?,
            tooling: get_b("tooling")?,
        })
    } else {
        None
    };

    let mut ops = OpsEngine::new("mcp-wo-costing");
    ops.replay_orders_from_store(resolved.db.as_ref(), Some(&resolved.company))
        .map_err(|e| {
            ToolResult::error(
                format!("failed replaying OpsEngine work orders: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let wo_key = WorkOrderId::new(work_order_id);
    let wo: WorkOrder = if let Some(live_wo) = ops.work_orders().get(&wo_key) {
        live_wo.clone()
    } else {
        // Fallback: synthesize WorkOrder from MasterStore `WorkOrderRecord` if created without ops events yet.
        let master_wo = resolved
            .db
            .with_reader(|conn| match MasterStore::get::<WorkOrderRecord>(conn, work_order_id) {
                Ok(v) => Ok(v.map(|s| s.data)),
                Err(err) if is_missing_master_table(&err) => Ok(None),
                Err(err) => Err(err),
            })
            .unwrap_or(None)
            .ok_or_else(|| {
                ToolResult::error(
                    format!(
                        "work order '{work_order_id}' not found in company '{}'",
                        resolved.company
                    ),
                    "Check `work_order_id` against live work orders in TenantDb.",
                )
            })?;
        WorkOrder {
            id: WorkOrderId::new(&master_wo.id),
            company: master_wo.company.clone(),
            plant: master_wo.plant_id.clone(),
            part_id: master_wo.item_id.clone(),
            revision: master_wo.revision.clone(),
            planned_qty: Qty::new(master_wo.qty_ordered + master_wo.qty_remake, Unit::Ea),
            completed_qty: master_wo.qty_completed,
            scrapped_qty: master_wo.qty_scrapped,
            status: match master_wo.status {
                MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
                MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
                MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
                    WorkOrderStatus::InProgress
                }
                MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
                MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => {
                    WorkOrderStatus::Closed
                }
            },
            routing_id: RoutingId::new(
                master_wo
                    .routing_id
                    .unwrap_or_else(|| format!("RT-{}", master_wo.item_id.as_str())),
            ),
            wbs_id: master_wo.wbs_id,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Decimal::ZERO,
            planned_start: master_wo.start_date,
            planned_due: master_wo.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: master_wo.cad_commit,
            reservations: Vec::new(),
            confirmations: Vec::new(),
            wip_material_cost: master_wo.actual_material_cost,
            wip_labor_cost: master_wo.actual_labor_cost,
            wip_machine_cost: master_wo.actual_overhead_cost,
            wip_scrapped_cost: master_wo.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        }
    };

    let sheet = compute_job_costing_sheet_with_breakdown(
        &wo,
        resolved.db.as_ref(),
        quoted_revenue,
        quoted_cost_total,
        quoted_breakdown.as_ref(),
    )
    .map_err(|e| {
        ToolResult::error(
            format!("failed computing job costing sheet for '{work_order_id}': {e}"),
            "Verify work order events in TenantDb.",
        )
    })?;

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "work_order_status": wo.status,
        "plant": wo.plant.as_str(),
        "revision": wo.revision.as_str(),
        "costing_sheet": sheet,
    })))
}

// ============================================================================
// 6. quality_coc_status
// ============================================================================

pub(crate) fn quality_coc_status(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let work_order_id = req_str(arguments, "work_order_id")?;

    let mut qm = QualityEngine::new("mcp-quality");
    qm.replay_from_store(resolved.db.as_ref(), Some(&resolved.company))
        .map_err(|e| {
            ToolResult::error(
                format!("failed replaying QualityEngine from TenantDb: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let mut matching_insp_ids: BTreeSet<String> = BTreeSet::new();
    let matching_inspections: Vec<Value> = qm
        .inspections()
        .values()
        .filter(|insp| insp.work_order_id.as_deref() == Some(work_order_id))
        .map(|insp| {
            matching_insp_ids.insert(insp.id.clone());
            json!({
                "inspection_id": insp.id,
                "part_id": insp.part_id.as_str(),
                "plan_id": insp.plan_id.0,
                "verdict": insp.verdict,
                "inspector_id": insp.inspector_id,
                "measurement_count": insp.measurements.len(),
                "serial_no": insp.serial_no.as_ref().map(|s| s.0.as_str()),
                "lot_id": insp.lot_id.as_ref().map(|l| l.0.as_str()),
            })
        })
        .collect();

    let open_ncrs: Vec<Value> = qm
        .ncrs()
        .values()
        .filter(|n| {
            n.inspection_record_id
                .as_ref()
                .is_some_and(|iid| matching_insp_ids.contains(iid))
        })
        .map(|n| {
            json!({
                "ncr_id": n.id.0,
                "part_id": n.part_id.as_str(),
                "status": n.status,
                "description": n.description,
            })
        })
        .collect();

    match qm.validate_coc_readiness(work_order_id) {
        Ok(report) => Ok(ToolResult::Json(json!({
            "company": resolved.company.as_str(),
            "tenant_slug": resolved.tenant_slug,
            "work_order_id": work_order_id,
            "ready": true,
            "status": "ready",
            "error_code": Value::Null,
            "reason": Value::Null,
            "report": report,
            "inspections": matching_inspections,
            "ncrs": open_ncrs,
            "registered_gauges": qm.gauge_registry().len(),
        }))),
        Err(err) => {
            let msg = err.to_string();
            let error_code = if msg.contains("COC_EVIDENCE_MISSING") {
                "COC_EVIDENCE_MISSING"
            } else if msg.contains("COC_INSPECTION_FAILED") {
                "COC_INSPECTION_FAILED"
            } else if msg.contains("COC_GAUGE_EXPIRED") {
                "COC_GAUGE_EXPIRED"
            } else {
                "COC_BLOCKED"
            };
            Ok(ToolResult::Json(json!({
                "company": resolved.company.as_str(),
                "tenant_slug": resolved.tenant_slug,
                "work_order_id": work_order_id,
                "ready": false,
                "status": "blocked",
                "error_code": error_code,
                "reason": msg,
                "report": Value::Null,
                "inspections": matching_inspections,
                "ncrs": open_ncrs,
                "registered_gauges": qm.gauge_registry().len(),
            })))
        }
    }
}

// ============================================================================
// 7. eco_blast_radius
// ============================================================================

fn parse_revision_bom_lines(raw: Option<&Value>, field: &str) -> Out<Vec<RevisionBomLine>> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(ToolResult::error(
                format!("{field}[{idx}] must be an object"),
                "Provide `{ component_part_id, qty, unit?, unit_cost?, line_no?, component_rev?, reference_designator? }`.",
            ));
        };
        let comp = obj
            .get("component_part_id")
            .or_else(|| obj.get("part_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ToolResult::error(
                    format!("{field}[{idx}] missing `component_part_id`"),
                    "Specify the component part ID.",
                )
            })?;
        let qty_dec = obj
            .get("qty")
            .or_else(|| obj.get("quantity"))
            .map(|v| parse_decimal_val(v, &format!("{field}[{idx}].qty")))
            .transpose()?
            .unwrap_or(Decimal::ONE);
        let unit = obj
            .get("unit")
            .and_then(Value::as_str)
            .and_then(|u| Unit::parse(u).ok())
            .unwrap_or(Unit::Ea);
        let unit_cost = obj
            .get("unit_cost")
            .map(|v| parse_decimal_val(v, &format!("{field}[{idx}].unit_cost")))
            .transpose()?
            .unwrap_or(Decimal::ZERO);
        let line_no = obj
            .get("line_no")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or(((idx + 1) * 10) as u32);
        out.push(RevisionBomLine {
            line_no,
            component_part_id: PartId::new(comp),
            component_rev: obj
                .get("component_rev")
                .and_then(Value::as_str)
                .map(Revision::new),
            qty: Qty::new(qty_dec, unit),
            unit_cost,
            reference_designator: obj
                .get("reference_designator")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            notes: obj
                .get("notes")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }
    Ok(out)
}

pub(crate) fn eco_blast_radius(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let eco_id = req_str(arguments, "eco_id")?;
    let part_id = req_str(arguments, "part_id")?;
    let from_rev = req_str(arguments, "from_revision")?;
    let to_rev = req_str(arguments, "to_revision")?;
    let effective_date =
        parse_opt_date(arguments, "effective_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let currency = Currency::new(opt_str(arguments, "currency").unwrap_or("USD")).map_err(|e| {
        ToolResult::error(
            format!("invalid currency: {e}"),
            "Use a 3-letter ISO currency code such as \"USD\".",
        )
    })?;

    let plants = list_all_master_safe::<PlantRecord>(&resolved.db, &resolved.company)?;
    let plant = opt_str(arguments, "plant")
        .map(PlantId::new)
        .or_else(|| plants.first().map(|p| p.plant_id.clone()))
        .unwrap_or_else(|| PlantId::new(format!("{}-01", resolved.company.as_str())));

    let reason = match opt_str(arguments, "reason")
        .unwrap_or("design_improvement")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "safety" => EcoReason::Safety,
        "quality_defect" | "quality" => EcoReason::QualityDefect,
        "regulatory_compliance" | "regulatory" => EcoReason::RegulatoryCompliance,
        "customer_request" | "customer" => EcoReason::CustomerRequest,
        "cost_reduction" | "cost" => EcoReason::CostReduction,
        "supplier_obsolescence" | "obsolescence" => EcoReason::SupplierObsolescence,
        _ => EcoReason::DesignImprovement,
    };
    let interchangeability = match opt_str(arguments, "interchangeability")
        .unwrap_or("non_interchangeable")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "interchangeable" | "drop_in" | "full" | "backward_compatible" | "backward" => {
            Interchangeability::DropIn
        }
        _ => Interchangeability::NonInterchangeable,
    };
    let process_kind = match opt_str(arguments, "process_kind")
        .unwrap_or("assembly")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "subtractive_cnc" | "cnc" | "subtractive" => ManufacturingProcessKind::SubtractiveCnc,
        "additive_print" | "additive" | "print" => ManufacturingProcessKind::AdditivePrint,
        _ => ManufacturingProcessKind::Assembly,
    };

    let before_bom = parse_revision_bom_lines(arguments.get("before_bom"), "before_bom")?;
    let after_bom = parse_revision_bom_lines(arguments.get("after_bom"), "after_bom")?;

    let item_std_cost = resolved
        .db
        .with_reader(|conn| match MasterStore::get::<ItemRecord>(conn, part_id) {
            Ok(v) => Ok(v.map(|s| s.data.standard_unit_cost_6dp)),
            Err(err) if is_missing_master_table(&err) => Ok(None),
            Err(err) => Err(err),
        })
        .unwrap_or(None)
        .unwrap_or(Decimal::ZERO);

    let before_bom_sum: Decimal = before_bom.iter().map(RevisionBomLine::extended_cost).sum();
    let after_bom_sum: Decimal = after_bom.iter().map(RevisionBomLine::extended_cost).sum();
    let before_unit_cost = parse_opt_decimal(arguments, "before_unit_cost")?.unwrap_or_else(|| {
        if before_bom_sum > Decimal::ZERO {
            before_bom_sum
        } else {
            item_std_cost
        }
    });
    let after_unit_cost = parse_opt_decimal(arguments, "after_unit_cost")?.unwrap_or_else(|| {
        if after_bom_sum > Decimal::ZERO {
            after_bom_sum
        } else {
            before_unit_cost
        }
    });

    // Optional real 3D before/after scenes loaded through `tools.folders.check`.
    let before_scene = if let Some(p) = opt_str(arguments, "before_scene_path") {
        let checked = check_abs_path(tools, p, "before_scene_path")?;
        let s = bomcad_io::load(&checked, &LoadOptions::default()).map_err(|e| {
            ToolResult::error(
                format!("failed loading before_scene_path '{}': {e}", checked.display()),
                "Pass a valid 3D CAD file path.",
            )
        })?;
        Some((checked.display().to_string(), s))
    } else {
        None
    };
    let after_scene = if let Some(p) = opt_str(arguments, "after_scene_path") {
        let checked = check_abs_path(tools, p, "after_scene_path")?;
        let s = bomcad_io::load(&checked, &LoadOptions::default()).map_err(|e| {
            ToolResult::error(
                format!("failed loading after_scene_path '{}': {e}", checked.display()),
                "Pass a valid 3D CAD file path.",
            )
        })?;
        Some((checked.display().to_string(), s))
    } else {
        None
    };

    // Hydrate LIVE ERP StockLedger, open PurchaseOrders, and open WorkOrders from TenantDb.
    let stock_ledger =
        StockLedger::project(resolved.db.as_ref(), &resolved.company).map_err(|e| {
            ToolResult::error(
                format!("failed projecting StockLedger: {e}"),
                "Ensure workspace.sqlite is healthy.",
            )
        })?;

    let mut live_pos: Vec<PurchaseOrder> = Vec::new();
    let mut seen_po_ids = BTreeSet::new();
    let po_events = resolved
        .db
        .query(&EventFilter {
            company: Some(resolved.company.clone()),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })
        .unwrap_or_default();
    let po_ids: BTreeSet<String> = po_events.into_iter().map(|e| e.aggregate_id).collect();
    for pid in po_ids {
        if let Ok(po) =
            PurchaseOrder::replay_from_store_for_company(resolved.db.as_ref(), &resolved.company, &pid)
        {
            seen_po_ids.insert(po.id.clone());
            live_pos.push(po);
        }
    }
    for mpo in list_all_master_safe::<PurchaseOrderRecord>(&resolved.db, &resolved.company)? {
        if seen_po_ids.contains(&mpo.id) {
            continue;
        }
        let status = match mpo.status {
            PurchaseOrderStatus::Draft => PoStatus::Draft,
            PurchaseOrderStatus::Issued => PoStatus::Approved,
            PurchaseOrderStatus::PartiallyReceived => PoStatus::PartiallyReceived,
            PurchaseOrderStatus::Received | PurchaseOrderStatus::Closed => PoStatus::Closed,
            PurchaseOrderStatus::Cancelled => PoStatus::Cancelled,
        };
        let po_lines: Vec<PoLine> = mpo
            .lines
            .iter()
            .map(|l| PoLine {
                line_no: l.line_no,
                part_id: l.item_id.clone(),
                description: l.description.clone(),
                ordered_qty: l.qty_ordered,
                received_qty: l.qty_received,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_cost,
                weight_kg_per_unit: None,
                expected_delivery: mpo.expected_date,
                wbs_id: None,
            })
            .collect();
        live_pos.push(PurchaseOrder {
            id: mpo.id,
            company: mpo.company,
            plant: mpo.plant_id,
            vendor_id: VendorId::new(mpo.vendor_id.as_str()),
            currency: mpo.currency,
            functional_currency: mpo.currency,
            fx_rate_to_functional: Decimal::ONE,
            status,
            rfq_id: None,
            created_by: "master_store".to_string(),
            approved_by: None,
            created_at: Utc::now(),
            approved_at: None,
            lines: po_lines,
            receipts: Vec::new(),
            cancel_reason: None,
        });
    }

    let mut ops = OpsEngine::new("mcp-eco-blast");
    let _ = ops.replay_orders_from_store(resolved.db.as_ref(), Some(&resolved.company));
    let mut live_wos: Vec<WorkOrder> = ops.work_orders().values().cloned().collect();
    let seen_wo_ids: BTreeSet<String> = live_wos.iter().map(|w| w.id.0.clone()).collect();
    for mwo in list_all_master_safe::<WorkOrderRecord>(&resolved.db, &resolved.company)? {
        if seen_wo_ids.contains(&mwo.id) {
            continue;
        }
        live_wos.push(WorkOrder {
            id: WorkOrderId::new(&mwo.id),
            company: mwo.company,
            plant: mwo.plant_id,
            part_id: mwo.item_id.clone(),
            revision: mwo.revision,
            planned_qty: Qty::new(mwo.qty_ordered + mwo.qty_remake, Unit::Ea),
            completed_qty: mwo.qty_completed,
            scrapped_qty: mwo.qty_scrapped,
            status: match mwo.status {
                MasterWorkOrderStatus::Planned => WorkOrderStatus::Planned,
                MasterWorkOrderStatus::Released => WorkOrderStatus::Released,
                MasterWorkOrderStatus::InProgress | MasterWorkOrderStatus::OnHold => {
                    WorkOrderStatus::InProgress
                }
                MasterWorkOrderStatus::Completed => WorkOrderStatus::Completed,
                MasterWorkOrderStatus::Closed | MasterWorkOrderStatus::Cancelled => {
                    WorkOrderStatus::Closed
                }
            },
            routing_id: RoutingId::new(
                mwo.routing_id
                    .unwrap_or_else(|| format!("RT-{}", mwo.item_id.as_str())),
            ),
            wbs_id: mwo.wbs_id,
            currency,
            functional_currency: currency,
            fx_rate: Decimal::ONE,
            standard_unit_cost: before_unit_cost,
            planned_start: mwo.start_date,
            planned_due: mwo.due_date,
            actual_start: None,
            actual_finish: None,
            git_commit: mwo.cad_commit,
            reservations: Vec::new(),
            confirmations: Vec::new(),
            wip_material_cost: mwo.actual_material_cost,
            wip_labor_cost: mwo.actual_labor_cost,
            wip_machine_cost: mwo.actual_overhead_cost,
            wip_scrapped_cost: mwo.actual_scrap_cost,
            wip_completed_fg_cost: Decimal::ZERO,
            variance_posted: Decimal::ZERO,
            wip_functional_balance: Decimal::ZERO,
        });
    }

    let mut wip_op_splits: BTreeMap<WorkOrderId, WorkOrderOpSplit> = BTreeMap::new();
    if let Some(splits_obj) = arguments.get("wip_op_splits").and_then(Value::as_object) {
        for (wo_id, split_v) in splits_obj {
            let Some(so) = split_v.as_object() else {
                continue;
            };
            let past = so
                .get("qty_past_affected_op")
                .map(|v| parse_decimal_val(v, "wip_op_splits.qty_past_affected_op"))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let raw = so
                .get("qty_raw_unstarted")
                .map(|v| parse_decimal_val(v, "wip_op_splits.qty_raw_unstarted"))
                .transpose()?
                .unwrap_or(Decimal::ZERO);
            let affected_op_seq = so
                .get("affected_op_seq")
                .and_then(Value::as_u64)
                .map(|n| n as u32);
            wip_op_splits.insert(
                WorkOrderId::new(wo_id),
                WorkOrderOpSplit {
                    affected_op_seq,
                    qty_past_affected_op: past,
                    qty_raw_unstarted: raw,
                },
            );
        }
    }

    let eco = Eco {
        id: EcoId::new(eco_id),
        company: resolved.company.clone(),
        plant,
        part_id: PartId::new(part_id),
        from_rev: Revision::new(from_rev),
        to_rev: Revision::new(to_rev),
        title: opt_str(arguments, "title")
            .unwrap_or("ECO Blast-Radius Assessment")
            .to_string(),
        description: opt_str(arguments, "description").unwrap_or("").to_string(),
        reason,
        interchangeability,
        status: EcoStatus::Draft,
        wbs_id: opt_str(arguments, "wbs_id").map(WbsId::new),
        effective_date,
        serial_from: None,
        git_commit: None,
        currency,
        before_bom,
        after_bom,
        before_unit_cost,
        after_unit_cost,
        before_scene: before_scene
            .as_ref()
            .map(|(p, s)| SceneRef::from_scene(p.clone(), s, None)),
        after_scene: after_scene
            .as_ref()
            .map(|(p, s)| SceneRef::from_scene(p.clone(), s, None)),
        rework_cost_per_unit: parse_opt_decimal(arguments, "rework_cost_per_unit")?,
        blast_radius: None,
        drafted_by: "mcp-eco-blast-radius".to_string(),
        drafted_at: Utc::now(),
        analyzed_by: None,
        analyzed_at: None,
        submitted_by: None,
        submitted_at: None,
        approved_by: None,
        approved_at: None,
        implemented_by: None,
        implemented_at: None,
        rejected_by: None,
        rejected_at: None,
        rejection_reason: None,
    };

    let options = BlastRadiusOptions {
        process_kind,
        include_all_company_plants: arguments
            .get("include_all_company_plants")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        cancel_open_pos_for_resourcing: arguments
            .get("cancel_open_pos_for_resourcing")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        affected_op_seq: arguments
            .get("affected_op_seq")
            .and_then(Value::as_u64)
            .map(|n| n as u32),
        wip_op_splits,
        replacement_bar_stock_unit_cost: parse_opt_decimal(
            arguments,
            "replacement_bar_stock_unit_cost",
        )?,
        change_order_setup_reprogram_fee: parse_opt_decimal(
            arguments,
            "change_order_setup_reprogram_fee",
        )?,
        change_order_markup_pct: parse_opt_decimal(arguments, "change_order_markup_pct")?,
        ..Default::default()
    };

    let input = BlastRadiusInput {
        before_scene: before_scene.as_ref().map(|(_, s)| s),
        after_scene: after_scene.as_ref().map(|(_, s)| s),
        stock_ledger: &stock_ledger,
        purchase_orders: &live_pos,
        work_orders: &live_wos,
        options,
    };

    let report = compute_blast_radius(&eco, &input).map_err(|e| {
        ToolResult::error(
            format!("ECO blast-radius computation failed: {e}"),
            "Check scene paths, BOM lines, and TenantDb state.",
        )
    })?;
    let actions = report.build_disposition_actions(
        &eco.to_rev,
        eco.after_unit_cost,
        &eco.interchangeability,
    );

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "eco_id": eco_id,
        "report": report,
        "recommended_disposition_actions": actions,
    })))
}

// ============================================================================
// 8. mrp_md04
// ============================================================================

pub(crate) fn mrp_md04(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let plant = opt_str(arguments, "plant");
    let part_filter = opt_str(arguments, "part_id");
    let planning_date =
        parse_opt_date(arguments, "planning_date")?.unwrap_or_else(|| Utc::now().date_naive());
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);
    let offset = arguments
        .get("offset")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(0);

    let hydrated = hydrate_live_mrp_v2(&resolved.db, &resolved.company, plant, planning_date, None)?;
    let output = run_live_mrp_v2(&hydrated, plant)?;

    let mut md04_lists: Vec<Value> = if !output.md04_by_key.is_empty() {
        output
            .md04_by_key
            .values()
            .filter(|list| {
                part_filter.is_none_or(|pf| list.part_id.as_str().eq_ignore_ascii_case(pf))
            })
            .map(|l| serde_json::to_value(l).unwrap_or(Value::Null))
            .collect()
    } else {
        output
            .md04
            .values()
            .filter(|list| {
                part_filter.is_none_or(|pf| list.part_id.as_str().eq_ignore_ascii_case(pf))
            })
            .map(|l| serde_json::to_value(l).unwrap_or(Value::Null))
            .collect()
    };

    let total_lists = md04_lists.len();
    let paged: Vec<Value> = md04_lists
        .drain(..)
        .skip(offset)
        .take(limit)
        .collect();

    let planned_orders: Vec<&PlannedOrder> = output
        .planned_orders
        .iter()
        .filter(|po| part_filter.is_none_or(|pf| po.part_id.as_str().eq_ignore_ascii_case(pf)))
        .collect();
    let exceptions: Vec<&_> = output
        .exceptions
        .iter()
        .filter(|ex| part_filter.is_none_or(|pf| ex.part_id.as_str().eq_ignore_ascii_case(pf)))
        .collect();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "plant": plant.unwrap_or(hydrated.default_plant.as_str()),
        "planning_date": planning_date.to_string(),
        "excluded_q_stock_count": hydrated.excluded_q_stock_count,
        "total_lists": total_lists,
        "offset": offset,
        "limit": limit,
        "returned_lists": paged.len(),
        "md04_lists": paged,
        "planned_orders": planned_orders,
        "exceptions": exceptions,
    })))
}

// ============================================================================
// 9. mrp_md07
// ============================================================================

pub(crate) fn mrp_md07(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let plant = opt_str(arguments, "plant");
    let mrp_controller = opt_str(arguments, "mrp_controller");
    let planning_date =
        parse_opt_date(arguments, "planning_date")?.unwrap_or_else(|| Utc::now().date_naive());

    let hydrated = hydrate_live_mrp_v2(&resolved.db, &resolved.company, plant, planning_date, None)?;
    let output = run_live_mrp_v2(&hydrated, plant)?;
    let cockpit = build_md07_cockpit(&output, mrp_controller, plant);
    let triage_records = resolved
        .db
        .list_mrp_exception_triage(&resolved.company)
        .unwrap_or_default();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "plant": plant,
        "mrp_controller": mrp_controller,
        "planning_date": planning_date.to_string(),
        "excluded_q_stock_count": hydrated.excluded_q_stock_count,
        "cockpit": cockpit,
        "triage_records": triage_records,
    })))
}

// ============================================================================
// 10. mrp_pegging
// ============================================================================

pub(crate) fn mrp_pegging(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let doc_id = req_str(arguments, "doc_id")?;
    let plant = opt_str(arguments, "plant");
    let planning_date =
        parse_opt_date(arguments, "planning_date")?.unwrap_or_else(|| Utc::now().date_naive());

    let hydrated = hydrate_live_mrp_v2(&resolved.db, &resolved.company, plant, planning_date, None)?;
    let output = run_live_mrp_v2(&hydrated, plant)?;
    let chains = trace_supply_to_root_demands(&output, doc_id);

    let direct_pegging_links: Vec<&_> = output
        .pegging_links
        .iter()
        .filter(|l| {
            l.planned_order_id == doc_id
                || l.root_demand_id == doc_id
                || l.part_id.as_str().eq_ignore_ascii_case(doc_id)
        })
        .collect();
    let supply_pegging_links: Vec<&_> = output
        .supply_pegging_links
        .iter()
        .filter(|l| {
            l.supply_doc_id == doc_id
                || l.root_demand_id == doc_id
                || l.part_id.as_str().eq_ignore_ascii_case(doc_id)
        })
        .collect();

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "planning_date": planning_date.to_string(),
        "doc_id": doc_id,
        "chain_count": chains.len(),
        "root_peg_chains": chains,
        "direct_pegging_links": direct_pegging_links,
        "supply_pegging_links": supply_pegging_links,
    })))
}

// ============================================================================
// 11. propose_mrp_reschedule (OMDU ReschedulePo / CancelPo / RescheduleWo)
// ============================================================================

pub(crate) fn propose_mrp_reschedule(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let action = req_str(arguments, "action")?.trim().to_ascii_lowercase();
    let plant = opt_str(arguments, "plant").map(PlantId::new);
    let reason = opt_str(arguments, "reason").map(ToOwned::to_owned);

    match action.as_str() {
        "reschedule_po" | "po_reschedule" => {
            let po_id = req_str(arguments, "po_id")?;
            let new_delivery = parse_req_date(arguments, "new_expected_delivery")?;
            let prev_delivery = parse_opt_date(arguments, "previous_expected_delivery")?;
            let line_no = arguments
                .get("line_no")
                .and_then(Value::as_u64)
                .map(|n| n as u32);

            let canonical = ProposalPayload::ReschedulePo(ReschedulePoPayload {
                po_id: po_id.to_string(),
                line_no,
                new_expected_delivery: new_delivery.to_string(),
                previous_expected_delivery: prev_delivery.map(|d| d.to_string()),
                reason: reason.clone(),
            });
            let checks = vec![
                VerificationCheck::pass(
                    "omdu_reschedule_po_valid",
                    format!("OMDU reschedule PO '{po_id}' to {new_delivery}"),
                )
                .with_code("MRP-OMDU-200"),
            ];
            let evidence = BTreeMap::from([
                ("omdu_action".to_string(), json!("reschedule_po")),
                ("po_id".to_string(), json!(po_id)),
                ("new_expected_delivery".to_string(), json!(new_delivery.to_string())),
            ]);
            stage_canonical_proposal(
                &resolved,
                arguments,
                WorkspaceArea::Operations,
                ProposalKind::ReschedulePo,
                "MRPO",
                plant,
                vec![Role::Buyer, Role::Planner, Role::Admin],
                format!("Reschedule PO {po_id} delivery to {new_delivery}"),
                reason.unwrap_or_else(|| {
                    format!("MRP OMDU reschedule of PO {po_id} to {new_delivery}.")
                }),
                canonical,
                Map::new(),
                checks,
                evidence,
                None,
            )
        }
        "cancel_po" | "po_cancel" => {
            let po_id = req_str(arguments, "po_id")?;
            let canonical = ProposalPayload::CancelPo(CancelPoPayload {
                po_id: po_id.to_string(),
                reason: reason.clone(),
            });
            let checks = vec![
                VerificationCheck::pass(
                    "omdu_cancel_po_valid",
                    format!("OMDU cancel excess PO '{po_id}'"),
                )
                .with_code("MRP-OMDU-200"),
            ];
            let evidence = BTreeMap::from([
                ("omdu_action".to_string(), json!("cancel_po")),
                ("po_id".to_string(), json!(po_id)),
            ]);
            stage_canonical_proposal(
                &resolved,
                arguments,
                WorkspaceArea::Operations,
                ProposalKind::CancelPo,
                "MRPC",
                plant,
                vec![Role::Buyer, Role::Planner, Role::Admin],
                format!("Cancel excess PO {po_id}"),
                reason.unwrap_or_else(|| format!("MRP OMDU cancellation of excess PO {po_id}.")),
                canonical,
                Map::new(),
                checks,
                evidence,
                None,
            )
        }
        "reschedule_wo" | "wo_reschedule" => {
            let wo_id = req_str(arguments, "work_order_id")?;
            let new_start = parse_req_date(arguments, "new_planned_start")?;
            let new_due = parse_req_date(arguments, "new_planned_due")?;
            let prev_due = parse_opt_date(arguments, "previous_planned_due")?;

            let mut checks = Vec::new();
            if new_due < new_start {
                checks.push(
                    VerificationCheck::fail(
                        "wo_reschedule_window",
                        format!("new_planned_due ({new_due}) precedes new_planned_start ({new_start})"),
                    )
                    .with_code("WO-RESCH-422"),
                );
            } else {
                checks.push(
                    VerificationCheck::pass(
                        "omdu_reschedule_wo_valid",
                        format!("OMDU reschedule WO '{wo_id}' to {new_start}..{new_due}"),
                    )
                    .with_code("MRP-OMDU-200"),
                );
            }
            let canonical = ProposalPayload::RescheduleWo(RescheduleWoPayload {
                work_order_id: wo_id.to_string(),
                new_planned_start: new_start.to_string(),
                new_planned_due: new_due.to_string(),
                previous_planned_due: prev_due.map(|d| d.to_string()),
                reason: reason.clone(),
            });
            let evidence = BTreeMap::from([
                ("omdu_action".to_string(), json!("reschedule_wo")),
                ("work_order_id".to_string(), json!(wo_id)),
                ("new_planned_start".to_string(), json!(new_start.to_string())),
                ("new_planned_due".to_string(), json!(new_due.to_string())),
            ]);
            stage_canonical_proposal(
                &resolved,
                arguments,
                WorkspaceArea::Operations,
                ProposalKind::RescheduleWo,
                "MRWO",
                plant,
                vec![Role::Planner, Role::ShopFloorOperator, Role::Admin],
                format!("Reschedule WO {wo_id} to {new_start} -> {new_due}"),
                reason.unwrap_or_else(|| {
                    format!("MRP OMDU reschedule of WO {wo_id} ({new_start} -> {new_due}).")
                }),
                canonical,
                Map::new(),
                checks,
                evidence,
                None,
            )
        }
        other => Err(ToolResult::error(
            format!("unsupported MRP reschedule action '{other}'"),
            "Use `action`: \"reschedule_po\", \"cancel_po\", or \"reschedule_wo\".",
        )),
    }
}

// ============================================================================
// 12. propose_stock_transfer (SOBSL=40 cross-plant STO)
// ============================================================================

pub(crate) fn propose_stock_transfer(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let from_plant = req_str(arguments, "from_plant")?;
    let to_plant = req_str(arguments, "to_plant")?;
    let part_id = req_str(arguments, "part_id")?;
    let quantity = parse_opt_decimal(arguments, "quantity")?.ok_or_else(|| {
        ToolResult::error(
            "missing required `quantity`",
            "Pass a positive transfer quantity.",
        )
    })?;
    let due_date = parse_opt_date(arguments, "due_date")?;
    let from_company = opt_str(arguments, "from_company").map(ToOwned::to_owned);
    let to_company = opt_str(arguments, "to_company").map(ToOwned::to_owned);

    let canonical = ProposalPayload::StockTransfer(StockTransferPayload {
        sto_id: opt_str(arguments, "sto_id").map(ToOwned::to_owned),
        from_company: from_company.clone(),
        from_plant: from_plant.to_string(),
        from_storage_location: opt_str(arguments, "from_storage_location").map(ToOwned::to_owned),
        to_company: to_company.clone(),
        to_plant: Some(to_plant.to_string()),
        to_storage_location: opt_str(arguments, "to_storage_location").map(ToOwned::to_owned),
        part_id: part_id.to_string(),
        quantity,
        due_date: due_date.map(|d| d.to_string()),
        segment: opt_str(arguments, "segment").map(ToOwned::to_owned),
    });

    let evidence = BTreeMap::from([
        ("sobsl".to_string(), json!("40")),
        ("from_plant".to_string(), json!(from_plant)),
        ("to_plant".to_string(), json!(to_plant)),
        ("part_id".to_string(), json!(part_id)),
        ("quantity".to_string(), json!(quantity.normalize().to_string())),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        ProposalKind::StockTransfer,
        "STO",
        Some(PlantId::new(to_plant)),
        vec![Role::Planner, Role::WarehouseOperator, Role::Buyer, Role::Admin],
        format!(
            "Transfer {} x {part_id}: {from_plant} -> {to_plant}",
            quantity.normalize()
        ),
        format!(
            "Staged SOBSL=40 Stock Transfer Order for {} x {part_id} from {from_plant} to {to_plant}.",
            quantity.normalize()
        ),
        canonical,
        Map::new(),
        Vec::new(),
        evidence,
        None,
    )
}

// ============================================================================
// 13. propose_bom_substitute (with optional live 3D bomcad-fit verification)
// ============================================================================

pub(crate) fn propose_bom_substitute(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = resolve_tenant_db_stage(tools, arguments)?;
    let parent_part_id = req_str(arguments, "parent_part_id")?;
    let original_part_id = req_str(arguments, "original_part_id")?;
    let substitute_part_id = req_str(arguments, "substitute_part_id")?;
    let plant = opt_str(arguments, "plant").map(PlantId::new);
    let qty_per = parse_opt_decimal(arguments, "qty_per")?;

    let mut measured_min_gap_mm = arguments
        .get("measured_min_gap_mm")
        .and_then(Value::as_f64);
    let mut measured_interference_mm3 = arguments
        .get("measured_interference_mm3")
        .and_then(Value::as_f64);
    let mut checks = Vec::new();
    let mut cad_fit_evidence = Value::Null;
    let mut cad_3d_link: Option<String> = None;

    let fit_id = opt_str(arguments, "fit_id");
    let fit_a = opt_str(arguments, "fit_a");
    let fit_b = opt_str(arguments, "fit_b");
    let cad_model = opt_str(arguments, "cad_model");

    if let Some(cad_project) = opt_str(arguments, "cad_project") {
        let opened = tools.open(cad_project)?;
        let handle = opened.handle.clone();
        let place = Place::Project(opened);
        if fit_id.is_some() || (fit_a.is_some() && fit_b.is_some()) {
            let mut req = json!({ "op": "fit.measure", "project": handle });
            if let Some(fid) = fit_id {
                req["fit"] = json!(fid);
            } else if let (Some(a), Some(b)) = (fit_a, fit_b) {
                req["a"] = json!(a);
                req["b"] = json!(b);
                if let Some(m) = cad_model {
                    req["model"] = json!(m);
                }
            }
            match tools.ask(req) {
                Ok(mut reply) => {
                    let view = reply["view"].take();
                    if let Some(obj) = reply.as_object_mut() {
                        obj.remove("view");
                        obj.remove("report");
                    }
                    let link = place.link(&view).ok();
                    cad_3d_link = link.clone();
                    let state = reply["state"].as_str().unwrap_or("unknown");
                    let least_mm = reply["least"]["mm"].as_f64();
                    let overlap_mm3 = reply["overlap"]["mm3"].as_f64().unwrap_or(0.0);
                    if let Some(g) = least_mm {
                        measured_min_gap_mm = Some(g);
                    }
                    measured_interference_mm3 = Some(overlap_mm3);

                    let clash = matches!(state, "cuts" | "interferes" | "fails" | "clash")
                        || overlap_mm3 > 1e-6
                        || least_mm.is_some_and(|m| m < -1e-6);
                    if clash {
                        checks.push(
                            VerificationCheck::fail(
                                "cad_3d_fit_check",
                                format!(
                                    "3D bomcad-fit rejected substitute '{substitute_part_id}' (state={state}, least_mm={least_mm:?}, overlap_mm3={overlap_mm3:.4})"
                                ),
                            )
                            .with_code("SUB-FIT-409"),
                        );
                    } else {
                        checks.push(
                            VerificationCheck::pass(
                                "cad_3d_fit_check",
                                format!(
                                    "3D bomcad-fit verified substitute '{substitute_part_id}' (state={state}, least_mm={})",
                                    least_mm
                                        .map(|m| format!("{m:.3}"))
                                        .unwrap_or_else(|| "n/a".to_string())
                                ),
                            )
                            .with_code("SUB-FIT-200"),
                        );
                    }
                    cad_fit_evidence = json!({
                        "state": state,
                        "least": reply.get("least").cloned().unwrap_or(Value::Null),
                        "overlap": reply.get("overlap").cloned().unwrap_or(Value::Null),
                        "link": link,
                    });
                }
                Err(err) => {
                    checks.push(
                        VerificationCheck::fail(
                            "cad_3d_fit_check",
                            format!("3D bomcad-fit invocation failed: {err:?}"),
                        )
                        .with_code("SUB-FIT-500"),
                    );
                }
            }
        }
    }

    let canonical = ProposalPayload::BomSubstitute(BomSubstitutePayload {
        parent_part_id: parent_part_id.to_string(),
        original_part_id: original_part_id.to_string(),
        substitute_part_id: substitute_part_id.to_string(),
        qty_per,
        measured_min_gap_mm,
        measured_interference_mm3,
    });

    let mut extra_fields = Map::new();
    if let Some(ref l) = cad_3d_link {
        extra_fields.insert("cad_3d_link".to_string(), json!(l));
    }

    let evidence = BTreeMap::from([
        ("parent_part_id".to_string(), json!(parent_part_id)),
        ("original_part_id".to_string(), json!(original_part_id)),
        ("substitute_part_id".to_string(), json!(substitute_part_id)),
        ("cad_fit".to_string(), cad_fit_evidence),
        ("cad_3d_link".to_string(), json!(cad_3d_link)),
    ]);

    stage_canonical_proposal(
        &resolved,
        arguments,
        WorkspaceArea::Operations,
        ProposalKind::BomSubstitute,
        "SUB",
        plant,
        vec![Role::Engineer, Role::Admin],
        format!("Substitute {original_part_id} -> {substitute_part_id} on {parent_part_id}"),
        format!(
            "Staged BOM substitute swap on {parent_part_id}: replace {original_part_id} with {substitute_part_id}."
        ),
        canonical,
        extra_fields,
        checks,
        evidence,
        None,
    )
}

// ============================================================================
// 14. hana_coverage (SAP HANA Sandbox Read-Only)
// ============================================================================

pub(crate) fn hana_coverage(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let custom_table = opt_str(arguments, "custom_table");
    let max_preview_rows = arguments
        .get("max_preview_rows")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, DEFAULT_CUSTOM_TABLE_INLINE_CAP))
        .unwrap_or(25);

    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA sandbox run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    let coverage = HanaSandboxStore::latest_coverage(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA coverage scorecard: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    let mut custom_table_previews = Vec::new();
    if let Some(tbl) = custom_table {
        let page = HanaSandboxStore::list_custom_table_preview(&resolved.db, tbl, max_preview_rows)
            .map_err(|e| {
                ToolResult::error(
                    format!("failed reading custom table preview '{tbl}': {e}"),
                    "Check table name in coverage.table_entries.",
                )
            })?;
        custom_table_previews.push(page);
    } else if let Some(ref cov) = coverage {
        for entry in cov
            .table_entries
            .iter()
            .filter(|e| {
                matches!(
                    e.mapping_status,
                    TableMappingStatus::PreservedCustomZ | TableMappingStatus::PreservedRaw
                )
            })
            .take(5)
        {
            if let Ok(page) = HanaSandboxStore::list_custom_table_preview(
                &resolved.db,
                &entry.sap_table,
                max_preview_rows,
            ) {
                custom_table_previews.push(page);
            }
        }
    }

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": run_meta.is_some(),
        "run": run_meta,
        "coverage": coverage,
        "custom_table_previews": custom_table_previews,
    })))
}

// ============================================================================
// 15. hana_lineage (SAP HANA Sandbox Read-Only)
// ============================================================================

pub(crate) fn hana_lineage(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);

    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    let mut records = if let Some(sap_table) = opt_str(arguments, "sap_table") {
        HanaSandboxStore::list_lineage_for_table(&resolved.db, sap_table).map_err(|e| {
            ToolResult::error(
                format!("failed querying HANA lineage for table '{sap_table}': {e}"),
                "Check sap_table name.",
            )
        })?
    } else if let Some(entity_id) = opt_str(arguments, "entity_id") {
        let entity_kind = opt_str(arguments, "entity_kind").unwrap_or("*");
        HanaSandboxStore::get_lineage(&resolved.db, entity_kind, entity_id).map_err(|e| {
            ToolResult::error(
                format!("failed querying HANA lineage for '{entity_kind}/{entity_id}': {e}"),
                "Check entity_kind and entity_id.",
            )
        })?
    } else {
        return Err(ToolResult::error(
            "missing `entity_id` or `sap_table`",
            "Pass either `sap_table` (e.g. \"MARA\", \"VBAP\") or `entity_id` (+ optional `entity_kind`).",
        ));
    };

    let total = records.len();
    records.truncate(limit);

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": run_meta.is_some(),
        "run_id": run_meta.as_ref().map(|r| r.report.run_id.as_str()),
        "mandt": run_meta.as_ref().map(|r| r.report.mandt.as_str()),
        "total": total,
        "returned": records.len(),
        "records": records,
    })))
}

// ============================================================================
// 16. hana_search_extensions (SAP HANA Sandbox Read-Only)
// ============================================================================

pub(crate) fn hana_search_extensions(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let query = req_str(arguments, "query")?;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(50);

    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    let hits = HanaSandboxStore::search_extensions(&resolved.db, query, limit).map_err(|e| {
        ToolResult::error(
            format!("failed searching HANA ZZ_* extensions & Z* tables: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": run_meta.is_some(),
        "run_id": run_meta.as_ref().map(|r| r.report.run_id.as_str()),
        "query": query,
        "count": hits.len(),
        "hits": hits,
    })))
}

// ============================================================================
// 17. hana_compare_source (SAP HANA Sandbox Read-Only)
// ============================================================================

pub(crate) fn hana_compare_source(
    tools: &Tools,
    arguments: &Map<String, Value>,
) -> Out<ToolResult> {
    let resolved = require_live_tenant_db_read(tools, arguments)?;
    let run_meta = HanaSandboxStore::latest_run_meta(&resolved.db).map_err(|e| {
        ToolResult::error(
            format!("failed reading HANA run metadata: {e}"),
            "Ensure workspace.sqlite is healthy.",
        )
    })?;
    if run_meta.is_none() {
        return Ok(ToolResult::Json(json!({
            "company": resolved.company.as_str(),
            "tenant_slug": resolved.tenant_slug,
            "has_hana_run": false,
            "live_source_checked": false,
            "report": Value::Null,
        })));
    }

    let (live_source_checked, report) = if let Some(sqlite_path) =
        opt_str(arguments, "source_sqlite_path")
    {
        let checked = check_abs_path(tools, sqlite_path, "source_sqlite_path")?;
        let src = SqliteHanaMirrorSource::open_read_only(&checked).map_err(|e| {
            ToolResult::error(
                format!("failed opening SQLite HANA mirror '{}': {e}", checked.display()),
                "Ensure source_sqlite_path points to a valid read-only SQLite HANA mirror.",
            )
        })?;
        let rep = HanaSandboxStore::compare_vs_source_live(&resolved.db, &src).map_err(|e| {
            ToolResult::error(
                format!("live HANA source comparison failed: {e}"),
                "Verify source_sqlite_path matches the imported MANDT.",
            )
        })?;
        (true, rep)
    } else if let Some(csv_dir) = opt_str(arguments, "source_csv_dir") {
        let checked = check_abs_path(tools, csv_dir, "source_csv_dir")?;
        let src = HanaCsvExportDirSource::open(&checked).map_err(|e| {
            ToolResult::error(
                format!("failed opening HANA CSV export dir '{}': {e}", checked.display()),
                "Ensure source_csv_dir points to a valid HANA CSV export folder.",
            )
        })?;
        let rep = HanaSandboxStore::compare_vs_source_live(&resolved.db, &src).map_err(|e| {
            ToolResult::error(
                format!("live HANA CSV source comparison failed: {e}"),
                "Verify source_csv_dir matches the imported MANDT.",
            )
        })?;
        (true, rep)
    } else {
        let rep = HanaSandboxStore::compare_vs_source(&resolved.db).map_err(|e| {
            ToolResult::error(
                format!("HANA sandbox comparison failed: {e}"),
                "Ensure a HANA sandbox run exists in workspace.sqlite.",
            )
        })?;
        (false, rep)
    };

    Ok(ToolResult::Json(json!({
        "company": resolved.company.as_str(),
        "tenant_slug": resolved.tenant_slug,
        "has_hana_run": true,
        "run_id": run_meta.as_ref().map(|r| r.report.run_id.as_str()),
        "live_source_checked": live_source_checked,
        "report": report,
    })))
}
