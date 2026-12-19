use bomcad_erp_core::{BusinessCalendar, PartId};
use bomcad_mrp::sap_extensions::{
    DateEffectiveBomEdge, QuotaArrangement, QuotaArrangementItem,
    allocate_by_quota_and_source_list, explode_date_effective_bom_with_alpgr,
};
use bomcad_mrp::{
    BomEdge, DemandSource, IndependentDemand, MakeOrBuyV2, MrpPartV2, MrpV2Input, run_mrp_v2,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn qty(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn quota(weights: &[Decimal]) -> QuotaArrangement {
    QuotaArrangement {
        quota_number: "Wire suppliers".into(),
        part_id: "wire".into(),
        plant: "shop".into(),
        valid_from: None,
        valid_to: None,
        items: weights
            .iter()
            .enumerate()
            .map(|(index, &quota_pct)| QuotaArrangementItem {
                item_no: index as u32 + 1,
                vendor_id: format!("Supplier {index}"),
                quota_pct,
                quota_allocated_qty: Decimal::ZERO,
                quota_base_qty: Decimal::ZERO,
            })
            .collect(),
    }
}

fn shares(total: Decimal, quota: &QuotaArrangement) -> Vec<Decimal> {
    let plan = allocate_by_quota_and_source_list(total, std::slice::from_ref(quota), &[]).unwrap();
    let mut result = vec![Decimal::ZERO; quota.items.len()];
    for line in plan.allocations {
        let item = quota
            .items
            .iter()
            .find(|i| i.vendor_id == line.vendor_id)
            .unwrap();
        let index = item.item_no as usize - 1;
        assert!(result[index].is_zero() && line.allocated_qty > Decimal::ZERO);
        result[index] = line.allocated_qty;
    }
    assert_eq!(result.iter().sum::<Decimal>(), total);
    result
}

#[test]
fn five_kits_have_the_same_purchase_plan_at_any_decimal_scale() {
    let day = |day| NaiveDate::from_ymd_opt(2026, 6, day).unwrap();
    let mut input = MrpV2Input::new(day(1), BusinessCalendar::standard_mon_fri("US"))
        .with_part(MrpPartV2::new(
            "kit",
            "shop",
            MakeOrBuyV2::Make,
            2,
            Decimal::ZERO,
        ))
        .with_part(MrpPartV2::new(
            "wire",
            "shop",
            MakeOrBuyV2::Buy,
            2,
            qty("12.00"),
        ))
        .with_quota_arrangements(vec![quota(&[34, 33, 33].map(Decimal::from))]);
    input.independent_demands.push(IndependentDemand {
        id: "Order".into(),
        part_id: "kit".into(),
        plant: "shop".into(),
        source: DemandSource::SalesOrder,
        due_date: day(22),
        qty: qty("5"),
    });
    for per_kit in ["2", "2.0", "2.00"] {
        input.bom_edges = vec![BomEdge::new("kit", "wire", qty(per_kit))];
        let plan = run_mrp_v2(&input).unwrap();
        let orders: Vec<_> = plan
            .planned_orders
            .iter()
            .filter(|o| o.part_id.as_str() == "wire")
            .map(|o| (plan.planned_order_vendors[&o.id].as_str(), o.qty))
            .collect();
        assert_eq!(
            orders,
            [
                ("Supplier 0", qty("4")),
                ("Supplier 1", qty("3")),
                ("Supplier 2", qty("3"))
            ]
        );
        assert_eq!(plan.total_planned_spend, qty("120.00"));
        assert!(
            plan.md04[&PartId::from("wire")]
                .rows
                .last()
                .unwrap()
                .available_qty
                .is_zero()
        );
        assert!(plan.exceptions.is_empty() && plan.blocked_sourcing_errors.is_empty());
    }
}

#[test]
fn whole_units_follow_the_largest_remainders_then_item_priority() {
    for a in 1..=98 {
        for b in 1..100 - a {
            let weights = [a, b, 100 - a - b];
            let mut suppliers = quota(&weights.map(Decimal::from));
            suppliers.items.reverse();
            let result = shares(qty("10.00"), &suppliers);
            let extras = 10 - weights.iter().map(|w| w / 10).sum::<usize>();
            for (i, w) in weights.iter().enumerate() {
                let ahead = weights
                    .iter()
                    .enumerate()
                    .filter(|&(j, other)| other % 10 > w % 10 || (other % 10 == w % 10 && j < i))
                    .count();
                assert_eq!(
                    result[i],
                    Decimal::from(w / 10 + usize::from(ahead < extras)),
                    "{weights:?}"
                );
            }
        }
    }
}

#[test]
fn a_single_whole_unit_goes_to_an_eligible_supplier() {
    let suppliers = quota(&["0", "0.50", "0.5"].map(qty));
    assert_eq!(shares(qty("1.0"), &suppliers), [0, 1, 0].map(Decimal::from));
}

#[test]
fn fractional_rounding_preserves_the_demand_even_when_the_first_share_is_tiny() {
    let suppliers = quota(&[1, 33, 33, 33].map(Decimal::from));
    assert_eq!(
        shares(qty("0.000002"), &suppliers),
        ["0", "0", "0.000001", "0.000001"].map(qty)
    );
    let thirds = quota(&[1, 1, 1].map(Decimal::from));
    assert_eq!(
        shares(qty("0.1000001"), &thirds),
        ["0.0333341", "0.033333", "0.033333"].map(qty)
    );
    let halves = quota(&[1, 1].map(Decimal::from));
    assert_eq!(
        shares(qty("0.000005"), &halves),
        ["0.000003", "0.000002"].map(qty)
    );
}

#[test]
fn alternative_components_share_the_whole_batch_in_priority_order() {
    let edges = [("B", 2), ("A", 1)].map(|(part, priority)| {
        DateEffectiveBomEdge::new("shop", "kit", part, qty("1.5")).with_alt_item_group(
            "clip",
            priority,
            qty("50"),
        )
    });
    let bill = explode_date_effective_bom_with_alpgr(
        &edges,
        NaiveDate::from_ymd_opt(2026, 6, 22).unwrap(),
        qty("2"),
    )
    .unwrap();
    assert_eq!(bill.qty_for_part(&PartId::from("A")), qty("2"));
    assert_eq!(bill.qty_for_part(&PartId::from("B")), qty("1"));
}

#[test]
fn the_larger_remainder_wins_even_at_the_last_decimal_place() {
    let tiny = Decimal::new(1, 28);
    let suppliers = quota(&[Decimal::ONE, Decimal::ONE + tiny]);
    assert_eq!(
        shares(Decimal::ONE, &suppliers),
        [Decimal::ZERO, Decimal::ONE]
    );
    assert_eq!(shares(tiny, &suppliers), [tiny, Decimal::ZERO]);
}

#[test]
fn only_the_final_shares_need_to_fit_the_quantity_field() {
    let suppliers = quota(&[Decimal::MAX, Decimal::MAX]);
    let half = Decimal::from_i128_with_scale(Decimal::MAX.mantissa() / 2, 0);
    assert_eq!(
        shares(Decimal::MAX, &suppliers),
        [half + Decimal::ONE, half]
    );
    let split = allocate_by_quota_and_source_list(Decimal::MAX, &[suppliers], &[]).unwrap();
    assert!(
        split
            .allocations
            .iter()
            .all(|line| line.effective_share_pct == qty("50"))
    );
}
