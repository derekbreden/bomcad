//! Derive a planning record from one item and its settings at one plant.
use bomcad_erp_core::PlantId;
use bomcad_master::{
    ItemKind, ItemRecord, MrpLotSizing, MrpType as MasterMrp, PlanningStrategy as Strategy,
    PlantMrpSettings, SpecialProcurement,
};
use rust_decimal::Decimal;

use crate::{
    LotSizingPolicy as Policy, LotSizingRule as Rule, MakeOrBuyV2 as Source, MrpPartV2, MrpType,
    PlanningStrategy,
};

/// Both component and assembly scrap are entered in percentage points.
pub fn scrap_fraction(points: Decimal) -> Decimal {
    (points.max(Decimal::ZERO) / Decimal::from(100)).normalize()
}

fn source(
    item: &ItemRecord,
    plant: &PlantId,
    settings: &PlantMrpSettings,
    has_bom: bool,
) -> Source {
    match settings.special_procurement {
        SpecialProcurement::StoTransfer40 => {
            return match &settings.source_plant {
                Some(origin) if origin != plant => Source::Transfer {
                    source_plant: origin.clone(),
                    transit_days: settings
                        .planned_delivery_days
                        .unwrap_or(settings.lead_time_days),
                },
                _ => Source::Buy,
            };
        }
        SpecialProcurement::Subcontract30 => return Source::Buy,
        SpecialProcurement::Phantom50 => return Source::Make,
        SpecialProcurement::None => (),
    }
    let code = settings
        .procurement_type
        .as_deref()
        .or(item.procurement_type.as_deref())
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let make = match code.as_str() {
        "E" => true,
        "F" => false,
        "X" => has_bom,
        _ => has_bom || matches!(item.kind, ItemKind::Manufactured | ItemKind::Phantom),
    };
    if make { Source::Make } else { Source::Buy }
}

fn strategy(settings: &PlantMrpSettings) -> PlanningStrategy {
    match settings.planning_strategy {
        Strategy::MakeToStock10 => PlanningStrategy::Mts10,
        Strategy::MakeToOrder20 => PlanningStrategy::Mto20,
        Strategy::PlanningWithFinalAssembly40 => {
            let before = i64::from(settings.bwd_consumption_days.unwrap_or(10));
            let after = i64::from(settings.fwd_consumption_days.unwrap_or(10));
            let mode = settings
                .consumption_mode
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let (backward_days, forward_days) = match mode.as_str() {
                "0" | "none" => (0, 0),
                "1" | "backward" | "backward_only" => (before, 0),
                "3" | "forward" | "forward_only" => (0, after),
                _ => (before, after),
            };
            PlanningStrategy::PlanningWithFinalAssembly40 {
                backward_days,
                forward_days,
            }
        }
    }
}

fn positive(quantity: Decimal) -> bool {
    quantity > Decimal::ZERO
}

fn lot_size(settings: &PlantMrpSettings) -> (Rule, Policy) {
    let exact = (Rule::LotForLot, Policy::LotForLot);
    match settings.lot_sizing {
        MrpLotSizing::EX => exact,
        MrpLotSizing::FX => {
            let qty = settings.fixed_lot_size.unwrap_or(Decimal::ONE);
            if positive(qty) {
                (Rule::FixedOrderQty(qty), Policy::FixedOrderQty(qty))
            } else {
                exact
            }
        }
        MrpLotSizing::PK => {
            let qty = settings
                .rounding_value
                .or(settings.fixed_lot_size)
                .unwrap_or(Decimal::ONE);
            if positive(qty) {
                (Rule::PackMultiple(qty), Policy::PackMultiple(qty))
            } else {
                exact
            }
        }
        MrpLotSizing::WB => (Rule::PeriodOfSupply(5), Policy::WeeklyBucket),
        MrpLotSizing::MB => (Rule::PeriodOfSupply(20), Policy::MonthlyBucket),
        MrpLotSizing::HB => match settings.max_stock_level.or(settings.max_lot_size) {
            Some(max_stock_level) if positive(max_stock_level) => {
                (Rule::LotForLot, Policy::ReplenishToMax { max_stock_level })
            }
            _ => exact,
        },
    }
}

impl MrpPartV2 {
    pub fn from_master(
        item: &ItemRecord,
        plant: &PlantId,
        settings: &PlantMrpSettings,
        has_bom: bool,
    ) -> Self {
        let origin = source(item, plant, settings, has_bom);
        let days = match &origin {
            Source::Make => settings.in_house_production_days,
            Source::Buy => settings.planned_delivery_days,
            Source::Transfer { transit_days, .. } => Some(*transit_days),
        }
        .unwrap_or(settings.lead_time_days);
        let mut part = Self::new(
            item.id.clone(),
            plant.clone(),
            origin,
            days,
            item.standard_unit_cost_6dp,
        );
        part.safety_stock = settings.safety_stock.max(Decimal::ZERO);
        part.mrp_type = match settings.mrp_type {
            MasterMrp::PD => MrpType::Pd,
            MasterMrp::ND => MrpType::NdNoPlanning,
            MasterMrp::VB => MrpType::VbReorderPoint {
                reorder_point: settings
                    .reorder_point
                    .unwrap_or(part.safety_stock)
                    .max(Decimal::ZERO),
            },
        };
        let controller = settings.mrp_controller.trim();
        part.mrp_controller = (!controller.is_empty()).then(|| controller.to_owned());
        part.planning_strategy = strategy(settings);
        let (rule, policy) = lot_size(settings);
        part.lot_sizing = rule;
        part.lot_sizing_policy = Some(policy);
        part.rounding_value = settings.rounding_value.filter(|q| positive(*q));
        part.min_lot_size = settings.min_lot_size.filter(|q| positive(*q));
        part.max_lot_size = settings.max_lot_size.filter(|q| positive(*q));
        part.safety_time_days = settings.safety_time_days.into();
        part.gr_processing_days = settings.gr_processing_days.into();
        part.planning_time_fence_days = settings.planning_time_fence_days.into();
        part.assembly_scrap_pct = scrap_fraction(settings.assembly_scrap_pct);
        part.is_phantom = matches!(item.kind, ItemKind::Phantom)
            || matches!(settings.special_procurement, SpecialProcurement::Phantom50);
        if matches!(
            settings.special_procurement,
            SpecialProcurement::Subcontract30
        ) {
            part.subcontract_vendor = Some(
                settings
                    .preferred_vendor_id
                    .as_ref()
                    .map_or("SUBCONTRACT", |id| id.as_str())
                    .to_owned(),
            );
        }
        part.discontinuation_date = settings.discontinuation_date;
        part.followup_part = settings.followup_item_id.clone();
        part.min_remaining_shelf_life_days = item.min_remaining_shelf_life_days.unwrap_or(0);
        part
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bearing() -> ItemRecord {
        serde_json::from_value(json!({
            "id": "BRG-9", "company": "US01", "sku": "BRG-9", "name": "Bearing",
            "base_unit": "ea", "kind": "purchased", "standard_unit_cost_6dp": "2",
            "default_sell_price":"4", "min_remaining_shelf_life_days": 30
        }))
        .unwrap()
    }

    #[test]
    fn a_percent_of_scrap_has_one_scale_for_both_components_and_assemblies() {
        for hundredths in [-10, 0, 1, 50, 100, 250] {
            let points = Decimal::new(hundredths, 2);
            let rate = Decimal::new(hundredths.max(0), 4);
            let settings = PlantMrpSettings {
                assembly_scrap_pct: points,
                ..Default::default()
            };
            let part = MrpPartV2::from_master(&bearing(), &PlantId::new("OH"), &settings, false);
            assert_eq!(part.assembly_scrap_pct, rate);
            assert_eq!(scrap_fraction(points), rate);
        }
    }

    #[test]
    fn the_same_item_can_be_bought_in_packs_or_made_at_another_plant() {
        let item = bearing();
        let mut settings = PlantMrpSettings {
            procurement_type: Some("F".into()),
            planned_delivery_days: Some(12),
            in_house_production_days: Some(3),
            lot_sizing: MrpLotSizing::PK,
            rounding_value: Some(24.into()),
            ..Default::default()
        };
        let bought = MrpPartV2::from_master(&item, &PlantId::new("OH"), &settings, true);
        assert_eq!(bought.make_or_buy, Source::Buy);
        assert_eq!(bought.lead_days, 12);
        assert_eq!(
            bought.lot_sizing_policy,
            Some(Policy::PackMultiple(24.into()))
        );
        assert_eq!(bought.min_remaining_shelf_life_days, 30);
        settings.procurement_type = Some("E".into());
        settings.lot_sizing = MrpLotSizing::EX;
        let made = MrpPartV2::from_master(&item, &PlantId::new("NE"), &settings, false);
        assert_eq!(made.make_or_buy, Source::Make);
        assert_eq!(made.lead_days, 3);
        assert_eq!(made.lot_sizing_policy, Some(Policy::LotForLot));
    }
}
