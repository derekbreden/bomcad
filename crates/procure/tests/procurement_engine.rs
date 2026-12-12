use chrono::{NaiveDate, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;

use bomcad_erp_core::{
    accounts, AccountCode, Actor, CompanyCode, Currency, ErpError, EventStore, FxTable,
    InMemoryEventStore, LotId, Money, PartId, PlantId, Role, Unit, VendorId, WbsId,
};
use bomcad_procure::{
    allocate_landed_cost, allocate_landed_costs, best_source_for, convert_rfq_to_po,
    match_and_post_vendor_invoice, rank_sources_for, three_way_match, AllocationBasis,
    GoodsReceiptLineInput, GoodsReceiptRequest, LandedCostCharge, LandedCostPostingContext,
    LandedCostTargetLine, LandedCostType, MatchBlockReason, MatchTolerance, PoLine, PoStatus,
    PriceBreak, PurchaseOrder, PurchasingInfoRecord, Rfq, RfqLine, RfqStatus, SourcingCatalog,
    ThreeWayMatchResult, Vendor, VendorInvoice, VendorInvoiceLine, VendorQuote, VendorQuoteLine,
};

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn sample_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 6, 15).unwrap()
}

fn actor_with_role(id: &str, role: Role) -> Actor {
    Actor {
        id: id.into(),
        display_name: id.into(),
        roles: vec![role],
        allowed_companies: vec![],
        allowed_plants: vec![],
    }
}

fn make_vendor(id: &str, name: &str, country: &str, ccy: Currency, rank: u32) -> Vendor {
    Vendor {
        id: VendorId::new(id),
        name: name.into(),
        country: country.into(),
        tax_id: Some(format!("{country}-TAX-{id}")),
        default_currency: ccy,
        payment_terms: "Net 30".into(),
        preferred_rank: rank,
        active: true,
        email: Some(format!("orders@{id}.example")),
        notes: None,
    }
}

fn make_pir(
    id: &str,
    vendor_id: &str,
    part_id: &str,
    ccy: Currency,
    breaks: Vec<(&str, &str)>,
    pack_size: &str,
    moq: &str,
    lead_days: u32,
    rank: u32,
    country: &str,
) -> PurchasingInfoRecord {
    PurchasingInfoRecord {
        id: id.into(),
        vendor_id: VendorId::new(vendor_id),
        part_id: PartId::new(part_id),
        vendor_part_number: Some(format!("VPN-{part_id}")),
        unit: Unit::Ea,
        currency: ccy,
        price_breaks: breaks
            .into_iter()
            .map(|(q, p)| PriceBreak {
                min_qty: d(q),
                unit_price: d(p),
            })
            .collect(),
        pack_size: d(pack_size),
        moq: d(moq),
        lead_days,
        preferred_rank: rank,
        country: country.into(),
        tax_id: None,
        valid_from: None,
        valid_to: None,
        active: true,
    }
}

// ============================================================================
// 1. Sourcing & Purchasing Info Records
// ============================================================================

#[test]
fn sourcing_selects_optimal_multi_currency_price_break_and_pack_rounding() {
    let as_of = sample_date();
    let mut fx = FxTable::new();
    // 1 EUR = 1.10 USD
    fx.add_rate(Currency::EUR, Currency::USD, d("1.10"), as_of, "ECB")
        .unwrap();

    let v_us = make_vendor("V-US", "Domestic Supply", "US", Currency::USD, 1);
    let v_de = make_vendor("V-DE", "Berlin Precision", "DE", Currency::EUR, 2);

    // US vendor: pack 10, MOQ 10, $10 at 1+, $9.00 at 50+
    let pir_us = make_pir(
        "PIR-US-1",
        "V-US",
        "P-VALVE",
        Currency::USD,
        vec![("1", "10.00"), ("50", "9.00")],
        "10",
        "10",
        5,
        1,
        "US",
    );
    // DE vendor: pack 25, MOQ 25, EUR 8.00 at 1+, EUR 7.20 at 50+
    let pir_de = make_pir(
        "PIR-DE-1",
        "V-DE",
        "P-VALVE",
        Currency::EUR,
        vec![("1", "8.00"), ("50", "7.20")],
        "25",
        "25",
        12,
        2,
        "DE",
    );

    let vendors = vec![v_us.clone(), v_de.clone()];
    let pirs = vec![pir_us.clone(), pir_de.clone()];

    // Qty 12:
    //   US -> pack-rounded 20 @ $10.00 = $200.00 USD
    //   DE -> pack-rounded 25 @ EUR 8.00 = EUR 200.00 = $220.00 USD
    // US wins on cost.
    let best_12 = best_source_for(
        &vendors,
        &pirs,
        &PartId::new("P-VALVE"),
        d("12"),
        Some(Currency::USD),
        Some(&fx),
        as_of,
    )
    .unwrap();
    assert_eq!(best_12.vendor_id, VendorId::new("V-US"));
    assert_eq!(best_12.order_qty, d("20"));
    assert_eq!(best_12.unit_price, Money::new(d("10.00"), Currency::USD));
    assert_eq!(best_12.extended_cost, Money::new(d("200.00"), Currency::USD));
    assert_eq!(best_12.lead_days, 5);

    // Qty 50:
    //   US -> 50 @ $9.00 = $450.00 USD
    //   DE -> 50 @ EUR 7.20 = EUR 360.00 * 1.10 = $396.00 USD
    // DE wins on cost.
    let best_50 = best_source_for(
        &vendors,
        &pirs,
        &PartId::new("P-VALVE"),
        d("50"),
        Some(Currency::USD),
        Some(&fx),
        as_of,
    )
    .unwrap();
    assert_eq!(best_50.vendor_id, VendorId::new("V-DE"));
    assert_eq!(best_50.order_qty, d("50"));
    assert_eq!(best_50.extended_cost, Money::new(d("360.00"), Currency::EUR));
    assert_eq!(
        best_50.comparison_cost,
        Money::new(d("396.00"), Currency::USD)
    );
    assert_eq!(best_50.lead_days, 12);

    // Ranked returns both candidates in order.
    let ranked = rank_sources_for(
        &vendors,
        &pirs,
        &PartId::new("P-VALVE"),
        d("50"),
        Some(Currency::USD),
        Some(&fx),
        as_of,
    )
    .unwrap();
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0].vendor_id, VendorId::new("V-DE"));
    assert_eq!(ranked[1].vendor_id, VendorId::new("V-US"));
}

#[test]
fn sourcing_catalog_event_sourced_roundtrip_and_rbac() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = actor_with_role("alice", Role::Buyer);
    let viewer = actor_with_role("bob", Role::Auditor);

    let mut catalog = SourcingCatalog::new();
    let vendor = make_vendor("V-100", "Acme Steel", "US", Currency::USD, 1);

    // Auditor cannot mutate vendor master.
    let err = catalog
        .upsert_vendor(vendor.clone(), &company, Some(plant.clone()), &viewer, &store, "w1")
        .unwrap_err();
    assert!(matches!(err, ErpError::Unauthorized { .. }));

    // Buyer succeeds.
    catalog
        .upsert_vendor(vendor.clone(), &company, Some(plant.clone()), &buyer, &store, "w1")
        .unwrap();
    let pir = make_pir(
        "PIR-100",
        "V-100",
        "SS-TUBE",
        Currency::USD,
        vec![("1", "75.00"), ("10", "68.50")],
        "1",
        "1",
        7,
        1,
        "US",
    );
    catalog
        .upsert_pir(pir, &company, Some(plant.clone()), &buyer, &store, "w1")
        .unwrap();

    let rebuilt = SourcingCatalog::rebuild_from_store(&store, Some(&company)).unwrap();
    assert_eq!(rebuilt.vendors.len(), 1);
    assert_eq!(rebuilt.pirs.len(), 1);
    assert_eq!(store.latest_seq().unwrap(), 2);

    let best = rebuilt
        .best_source_for(&PartId::new("SS-TUBE"), d("10"), None, None, sample_date())
        .unwrap();
    assert_eq!(best.extended_cost, Money::new(d("685.00"), Currency::USD));
}

#[test]
fn sourcing_respects_validity_dates_inactive_vendors_and_tiebreakers() {
    let as_of = sample_date();
    let v_inactive = Vendor {
        active: false,
        ..make_vendor("V-DEAD", "Inactive Co", "US", Currency::USD, 1)
    };
    let v_slow = make_vendor("V-SLOW", "Slow Co", "US", Currency::USD, 1);
    let v_fast_rank2 = make_vendor("V-FAST2", "Fast Rank 2", "US", Currency::USD, 2);
    let v_fast_rank1 = make_vendor("V-FAST1", "Fast Rank 1", "US", Currency::USD, 1);

    let pir_dead = make_pir("P1", "V-DEAD", "PART-X", Currency::USD, vec![("1", "1.00")], "1", "1", 1, 1, "US");
    let mut pir_expired = make_pir("P2", "V-SLOW", "PART-X", Currency::USD, vec![("1", "1.00")], "1", "1", 1, 1, "US");
    pir_expired.valid_to = Some(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
    let pir_slow = make_pir("P3", "V-SLOW", "PART-X", Currency::USD, vec![("1", "10.00")], "1", "1", 14, 1, "US");
    let pir_fast2 = make_pir("P4", "V-FAST2", "PART-X", Currency::USD, vec![("1", "10.00")], "1", "1", 5, 2, "US");
    let pir_fast1 = make_pir("P5", "V-FAST1", "PART-X", Currency::USD, vec![("1", "10.00")], "1", "1", 5, 1, "US");

    let best = best_source_for(
        &[v_inactive, v_slow, v_fast_rank2, v_fast_rank1],
        &[pir_dead, pir_expired, pir_slow, pir_fast2, pir_fast1],
        &PartId::new("PART-X"),
        d("5"),
        None,
        None,
        as_of,
    )
    .unwrap();
    // Same price ($50) -> shortest lead time (5d) -> preferred_rank (1) wins.
    assert_eq!(best.vendor_id, VendorId::new("V-FAST1"));
}

#[test]
fn po_cancel_and_cumulative_multi_invoice_overbilling_block_and_gr_landed_cost() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = actor_with_role("buyer", Role::Buyer);
    let wh = actor_with_role("wh", Role::WarehouseOperator);
    let acct = actor_with_role("acct", Role::Accountant);

    // 1. Draft -> Cancel -> Replay
    let mut cancelled_po = PurchaseOrder::draft(
        "PO-CANCEL-1",
        company.clone(),
        plant.clone(),
        VendorId::new("V-1"),
        Currency::USD,
        Currency::USD,
        d("1"),
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("P-1"),
            description: "Cancelled line".into(),
            ordered_qty: d("5"),
            received_qty: d("0"),
            invoiced_qty: d("0"),
            unit: Unit::Ea,
            unit_price: d("10.00"),
            weight_kg_per_unit: Some(d("1.0")),
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    cancelled_po
        .cancel("Design superseded", &buyer, &store, "w1")
        .unwrap();
    let replayed_cancel = PurchaseOrder::replay_from_store(&store, "PO-CANCEL-1").unwrap();
    assert_eq!(replayed_cancel.status, PoStatus::Cancelled);
    assert_eq!(
        replayed_cancel.cancel_reason.as_deref(),
        Some("Design superseded")
    );

    // 2. Partial GR -> LandedCostTargetLine::from_goods_receipt -> Sequential partial invoices -> Cumulative overbilling blocked
    let mut po = PurchaseOrder::draft(
        "PO-MULTI-INV",
        company.clone(),
        plant.clone(),
        VendorId::new("V-1"),
        Currency::USD,
        Currency::USD,
        d("1"),
        None,
        vec![
            PoLine {
                line_no: 1,
                part_id: PartId::new("P-TUBE"),
                description: "SS Tube".into(),
                ordered_qty: d("10"),
                received_qty: d("0"),
                invoiced_qty: d("0"),
                unit: Unit::Ea,
                unit_price: d("50.00"),
                weight_kg_per_unit: Some(d("3.0")),
                wbs_id: None,
                expected_delivery: None,
            },
            PoLine {
                line_no: 2,
                part_id: PartId::new("P-CAP"),
                description: "Endcap".into(),
                ordered_qty: d("20"),
                received_qty: d("0"),
                invoiced_qty: d("0"),
                unit: Unit::Ea,
                unit_price: d("25.00"),
                weight_kg_per_unit: Some(d("0.5")),
                wbs_id: Some(WbsId::new("WBS-99")),
                expected_delivery: None,
            },
        ],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&buyer, &store, "w1").unwrap();
    let (gr, _gr_je) = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-M1".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![
                    GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: d("6"),
                        lot_id: Some(LotId::new("LOT-T")),
                        storage_location: None,
                    },
                    GoodsReceiptLineInput {
                        po_line_no: 2,
                        quantity_received: d("10"),
                        lot_id: Some(LotId::new("LOT-C")),
                        storage_location: None,
                    },
                ],
            },
            &wh,
            &store,
            "w1",
        )
        .unwrap();

    // Allocate freight from GR directly using helper.
    let targets = LandedCostTargetLine::from_goods_receipt(&po, &gr);
    assert_eq!(targets[0].total_weight_kg, d("18")); // 6 * 3.0 kg
    assert_eq!(targets[1].total_weight_kg, d("5"));  // 10 * 0.5 kg
    let lc = allocate_landed_cost(
        &LandedCostCharge {
            id: "LC-M1".into(),
            cost_type: LandedCostType::Freight,
            description: "UPS Ground".into(),
            amount: Money::new(d("23.00"), Currency::USD),
            basis: AllocationBasis::ByWeight,
            vendor_id: None,
            credit_account: None,
        },
        &targets,
        &LandedCostPostingContext {
            company: company.clone(),
            posting_date: sample_date(),
            functional_currency: Currency::USD,
            fx_rate_to_functional: d("1"),
            posted_by: "acct".into(),
        },
    )
    .unwrap();
    assert_eq!(lc.allocations[0].allocated_amount.amount, d("18.00"));
    assert_eq!(lc.allocations[1].allocated_amount.amount, d("5.00"));
    lc.journal_entry.validate_balanced().unwrap();

    // Invoice #1 bills 4 of 6 received on line 1 -> Matched!
    let tol = MatchTolerance::strict();
    let inv1 = VendorInvoice {
        invoice_id: "INV-PART-1".into(),
        company: company.clone(),
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-TUBE"),
            invoiced_qty: d("4"),
            invoiced_unit_price: d("50.00"),
            invoiced_amount: None,
        }],
    };
    let m1 = match_and_post_vendor_invoice(&mut po, &inv1, &tol, &acct, &store, "w1").unwrap();
    assert!(matches!(m1, ThreeWayMatchResult::Matched { .. }));
    assert_eq!(po.lines[0].invoiced_qty, d("4"));
    assert_eq!(po.lines[0].uninvoiced_received_qty(), d("2"));

    // Invoice #2 tries to bill 3 more on line 1 (4 + 3 = 7 > 6 received) -> Blocked!
    let inv2 = VendorInvoice {
        invoice_id: "INV-PART-2".into(),
        company,
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-TUBE"),
            invoiced_qty: d("3"),
            invoiced_unit_price: d("50.00"),
            invoiced_amount: None,
        }],
    };
    let m2 = match_and_post_vendor_invoice(&mut po, &inv2, &tol, &acct, &store, "w1").unwrap();
    assert!(matches!(m2, ThreeWayMatchResult::Blocked { .. }));
    // Blocked invoice did not mutate PO invoiced_qty.
    assert_eq!(po.lines[0].invoiced_qty, d("4"));
}

// ============================================================================
// 2. RFQ Comparison, PO Lifecycle, RBAC, Partial GR, ETO Q-Stock & Replay
// ============================================================================

#[test]
fn rfq_to_po_partial_gr_qstock_and_full_lifecycle_replay() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = actor_with_role("buyer-1", Role::Buyer);
    let warehouse = actor_with_role("wh-1", Role::WarehouseOperator);
    let accountant = actor_with_role("acct-1", Role::Accountant);
    let agent = actor_with_role("agent-1", Role::Agent);
    let as_of = sample_date();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::EUR, Currency::USD, d("1.10"), as_of, "ECB")
        .unwrap();

    let mut rfq = Rfq::create(
        "RFQ-2026-001",
        company.clone(),
        plant.clone(),
        Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap()),
        vec![
            RfqLine {
                line_no: 1,
                part_id: PartId::new("P-RAW-1"),
                description: "Standard SS Fitting".into(),
                quantity: d("10"),
                unit: Unit::Ea,
                wbs_id: None,
                weight_kg_per_unit: Some(d("0.5")),
            },
            RfqLine {
                line_no: 2,
                part_id: PartId::new("P-ETO-1"),
                description: "Custom Project Manifold".into(),
                quantity: d("4"),
                unit: Unit::Ea,
                wbs_id: Some(WbsId::new("WBS-PROJ-42")),
                weight_kg_per_unit: Some(d("2.5")),
            },
        ],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();

    // Quote 1: USD expensive
    rfq.add_quote(VendorQuote {
        quote_id: "Q-USD".into(),
        vendor_id: VendorId::new("V-US"),
        currency: Currency::USD,
        valid_until: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        quoted_at: Utc::now(),
        lines: vec![
            VendorQuoteLine {
                rfq_line_no: 1,
                unit_price: d("15.00"),
                lead_days: 5,
                pack_size: d("1"),
                moq: d("1"),
                notes: None,
            },
            VendorQuoteLine {
                rfq_line_no: 2,
                unit_price: d("120.00"),
                lead_days: 14,
                pack_size: d("1"),
                moq: d("1"),
                notes: None,
            },
        ],
    })
    .unwrap();

    // Quote 2: EUR cheaper when converted @ 1.10
    rfq.add_quote(VendorQuote {
        quote_id: "Q-EUR".into(),
        vendor_id: VendorId::new("V-DE"),
        currency: Currency::EUR,
        valid_until: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
        quoted_at: Utc::now(),
        lines: vec![
            VendorQuoteLine {
                rfq_line_no: 1,
                unit_price: d("10.00"),
                lead_days: 10,
                pack_size: d("1"),
                moq: d("1"),
                notes: None,
            },
            VendorQuoteLine {
                rfq_line_no: 2,
                unit_price: d("100.00"),
                lead_days: 18,
                pack_size: d("1"),
                moq: d("1"),
                notes: None,
            },
        ],
    })
    .unwrap();

    // Quote 3: Expired
    rfq.add_quote(VendorQuote {
        quote_id: "Q-OLD".into(),
        vendor_id: VendorId::new("V-OLD"),
        currency: Currency::USD,
        valid_until: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        quoted_at: Utc::now(),
        lines: vec![],
    })
    .unwrap();

    let comp = rfq.compare_quotes(Currency::USD, Some(&fx), as_of).unwrap();
    assert_eq!(comp.expired_quote_ids, vec!["Q-OLD".to_string()]);
    assert_eq!(comp.ranked_quotes.len(), 2);
    // EUR quote: (10*10 + 4*100) = 500 EUR -> 550 USD vs USD quote: (150 + 480) = 630 USD
    assert_eq!(comp.ranked_quotes[0].quote_id, "Q-EUR");
    assert_eq!(
        comp.ranked_quotes[0].total_comparison_currency,
        Money::new(d("550.00"), Currency::USD)
    );

    // Convert winning quote to PO.
    let mut po = convert_rfq_to_po(
        &mut rfq,
        "Q-EUR",
        "PO-2026-001",
        Currency::USD,
        d("1.10"),
        as_of,
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(rfq.status, RfqStatus::Awarded);
    assert_eq!(po.status, PoStatus::Draft);
    assert_eq!(po.lines[1].wbs_id, Some(WbsId::new("WBS-PROJ-42")));

    // RBAC check: Agent and WarehouseOperator cannot approve PO.
    assert!(matches!(
        po.approve(&agent, &store, "w1").unwrap_err(),
        ErpError::Unauthorized { .. }
    ));
    assert!(matches!(
        po.approve(&warehouse, &store, "w1").unwrap_err(),
        ErpError::Unauthorized { .. }
    ));

    // Buyer approves PO.
    po.approve(&buyer, &store, "w1").unwrap();
    assert_eq!(po.status, PoStatus::Approved);

    // Partial Goods Receipt #1: 6 of 10 on line 1 (Raw), 2 of 4 on line 2 (Q-Stock).
    let (gr1, je1) = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-001".into(),
                receipt_date: NaiveDate::from_ymd_opt(2026, 6, 25).unwrap(),
                delivery_note: Some("DN-101".into()),
                fx_rate_to_functional: None,
                lines: vec![
                    GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: d("6"),
                        lot_id: Some(LotId::new("LOT-A1")),
                        storage_location: Some("RAW".into()),
                    },
                    GoodsReceiptLineInput {
                        po_line_no: 2,
                        quantity_received: d("2"),
                        lot_id: Some(LotId::new("LOT-Q1")),
                        storage_location: Some("Q-PROJ".into()),
                    },
                ],
            },
            &warehouse,
            &store,
            "w1",
        )
        .unwrap();

    assert_eq!(po.status, PoStatus::PartiallyReceived);
    assert_eq!(po.lines[0].open_qty(), d("4"));
    assert_eq!(po.lines[1].open_qty(), d("2"));
    assert_eq!(gr1.total_value().unwrap(), Money::new(d("260.00"), Currency::EUR));
    je1.validate_balanced().unwrap();

    // Verify account codes: line 1 -> 1300 Raw, line 2 -> 1330 Q-Stock, both credited to 2110 GR/IR.
    let raw_dr: Decimal = je1
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::INVENTORY_RAW)
        .map(|l| l.debit)
        .sum();
    let q_dr: Decimal = je1
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::INVENTORY_Q_STOCK)
        .map(|l| l.debit)
        .sum();
    let grir_cr: Decimal = je1
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
        .map(|l| l.credit)
        .sum();
    assert_eq!(raw_dr, d("60.00"));
    assert_eq!(q_dr, d("200.00"));
    assert_eq!(grir_cr, d("260.00"));

    // Over-receipt beyond open quantity must be rejected.
    let over_err = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-BAD".into(),
                receipt_date: NaiveDate::from_ymd_opt(2026, 6, 26).unwrap(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("5"), // only 4 open
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &warehouse,
            &store,
            "w1",
        )
        .unwrap_err();
    assert!(matches!(over_err, ErpError::Validation(_)));

    // Partial Goods Receipt #2 completes remaining open quantities.
    let (_gr2, je2) = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-002".into(),
                receipt_date: NaiveDate::from_ymd_opt(2026, 6, 28).unwrap(),
                delivery_note: Some("DN-102".into()),
                fx_rate_to_functional: None,
                lines: vec![
                    GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: d("4"),
                        lot_id: Some(LotId::new("LOT-A2")),
                        storage_location: Some("RAW".into()),
                    },
                    GoodsReceiptLineInput {
                        po_line_no: 2,
                        quantity_received: d("2"),
                        lot_id: Some(LotId::new("LOT-Q2")),
                        storage_location: Some("Q-PROJ".into()),
                    },
                ],
            },
            &warehouse,
            &store,
            "w1",
        )
        .unwrap();
    je2.validate_balanced().unwrap();
    assert_eq!(po.status, PoStatus::Received);
    assert_eq!(po.lines[0].open_qty(), d("0"));
    assert_eq!(po.lines[1].open_qty(), d("0"));

    // Cannot cancel after receipt.
    assert!(po.cancel("too late", &buyer, &store, "w1").is_err());

    // 3-Way Match full vendor invoice with small unfavorable variance within tolerance.
    let inv = VendorInvoice {
        invoice_id: "INV-DE-900".into(),
        company: company.clone(),
        vendor_id: VendorId::new("V-DE"),
        po_id: po.id.clone(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 6, 29).unwrap(),
        posting_date: NaiveDate::from_ymd_opt(2026, 6, 30).unwrap(),
        currency: Currency::EUR,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1.10"),
        lines: vec![
            VendorInvoiceLine {
                line_no: 1,
                po_line_no: 1,
                part_id: PartId::new("P-RAW-1"),
                invoiced_qty: d("10"),
                invoiced_unit_price: d("10.20"), // +2% (+2.00 EUR)
                invoiced_amount: None,
            },
            VendorInvoiceLine {
                line_no: 2,
                po_line_no: 2,
                part_id: PartId::new("P-ETO-1"),
                invoiced_qty: d("4"),
                invoiced_unit_price: d("99.00"), // -1% (-4.00 EUR favorable)
                invoiced_amount: None,
            },
        ],
    };

    let tol = MatchTolerance::new(d("0"), d("0.05"), d("10.00")).unwrap();
    let res = match_and_post_vendor_invoice(&mut po, &inv, &tol, &accountant, &store, "w1").unwrap();
    match res {
        ThreeWayMatchResult::MatchedWithVariance {
            total_ppv,
            journal_entry,
            ..
        } => {
            // +2.00 - 4.00 = -2.00 EUR net favorable PPV
            assert_eq!(total_ppv, Money::new(d("-2.00"), Currency::EUR));
            journal_entry.validate_balanced().unwrap();
            // GR/IR cleared = 100 + 400 = 500 EUR (matches GR1 260 + GR2 240 = 500 EUR!)
            let grir_dr: Decimal = journal_entry
                .lines
                .iter()
                .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
                .map(|l| l.debit)
                .sum();
            let ap_cr: Decimal = journal_entry
                .lines
                .iter()
                .filter(|l| l.account.as_str() == accounts::ACCOUNTS_PAYABLE)
                .map(|l| l.credit)
                .sum();
            assert_eq!(grir_dr, d("500.00"));
            assert_eq!(ap_cr, d("498.00"));
        }
        other => panic!("expected MatchedWithVariance, got {other:?}"),
    }
    assert_eq!(po.status, PoStatus::Invoiced);

    // Close PO.
    po.close(&buyer, &store, "w1").unwrap();
    assert_eq!(po.status, PoStatus::Closed);

    // Event-sourced replay matches final state exactly.
    let replayed = PurchaseOrder::replay_from_store(&store, "PO-2026-001").unwrap();
    assert_eq!(replayed.status, PoStatus::Closed);
    assert_eq!(replayed.receipts.len(), 2);
    assert_eq!(replayed.lines[0].received_qty, d("10"));
    assert_eq!(replayed.lines[0].invoiced_qty, d("10"));
    assert_eq!(replayed.lines[1].received_qty, d("4"));
    assert_eq!(replayed.lines[1].invoiced_qty, d("4"));
}

// ============================================================================
// 3. Landed Cost Allocation (ByValue, ByWeight, ByQuantity, Penny Conservation)
// ============================================================================

#[test]
fn landed_cost_exact_penny_reconciliation_and_batch_allocation() {
    let ctx = LandedCostPostingContext {
        company: CompanyCode::new("US01"),
        posting_date: sample_date(),
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        posted_by: "acct-1".into(),
    };

    // 3 equal lines splitting $100.00 -> $33.34 + $33.33 + $33.33 = $100.00 exact!
    let targets = vec![
        LandedCostTargetLine {
            gr_id: "GR-10".into(),
            po_id: "PO-10".into(),
            po_line_no: 1,
            part_id: PartId::new("P-1"),
            lot_id: Some(LotId::new("L1")),
            wbs_id: None,
            quantity: d("10"),
            line_value: d("100.00"),
            total_weight_kg: d("5.0"),
        },
        LandedCostTargetLine {
            gr_id: "GR-10".into(),
            po_id: "PO-10".into(),
            po_line_no: 2,
            part_id: PartId::new("P-2"),
            lot_id: Some(LotId::new("L2")),
            wbs_id: Some(WbsId::new("WBS-7")),
            quantity: d("10"),
            line_value: d("100.00"),
            total_weight_kg: d("15.0"),
        },
        LandedCostTargetLine {
            gr_id: "GR-10".into(),
            po_id: "PO-10".into(),
            po_line_no: 3,
            part_id: PartId::new("P-3"),
            lot_id: Some(LotId::new("L3")),
            wbs_id: None,
            quantity: d("10"),
            line_value: d("100.00"),
            total_weight_kg: d("10.0"),
        },
    ];

    let charges = vec![
        LandedCostCharge {
            id: "LC-FREIGHT".into(),
            cost_type: LandedCostType::Freight,
            description: "Ocean + Drayage".into(),
            amount: Money::new(d("100.00"), Currency::USD),
            basis: AllocationBasis::ByWeight, // 5 : 15 : 10 (total 30 kg)
            vendor_id: Some(VendorId::new("V-FRT")),
            credit_account: None,
        },
        LandedCostCharge {
            id: "LC-DUTY".into(),
            cost_type: LandedCostType::CustomsDuty,
            description: "HTS 8414 duty".into(),
            amount: Money::new(d("100.00"), Currency::USD),
            basis: AllocationBasis::ByValue, // 100 : 100 : 100 -> 33.34 + 33.33 + 33.33
            vendor_id: Some(VendorId::new("V-BROKER")),
            credit_account: Some(AccountCode::from(accounts::ACCOUNTS_PAYABLE)),
        },
        LandedCostCharge {
            id: "LC-BROKER".into(),
            cost_type: LandedCostType::Brokerage,
            description: "Customs clearance fee".into(),
            amount: Money::new(d("40.00"), Currency::USD),
            basis: AllocationBasis::ByQuantity, // 10 : 10 : 10
            vendor_id: Some(VendorId::new("V-BROKER")),
            credit_account: None,
        },
    ];

    let summary = allocate_landed_costs(&charges, &targets, &ctx).unwrap();
    assert_eq!(summary.grand_total, Money::new(d("240.00"), Currency::USD));

    // Verify exact sum across all charges and lines.
    let line_sum: Decimal = summary
        .total_by_line
        .values()
        .map(|m| m.amount)
        .sum();
    assert_eq!(line_sum, d("240.00"));

    // Weight-based freight: line 2 has largest weight (15/30 = 50.00 exact),
    // line 1 (5/30 = 16.67), line 3 (10/30 = 33.33) -> 16.67 + 50.00 + 33.33 = 100.00 exact!
    let freight = &summary.results[0];
    assert_eq!(freight.allocations[0].allocated_amount.amount, d("16.67"));
    assert_eq!(freight.allocations[1].allocated_amount.amount, d("50.00"));
    assert_eq!(freight.allocations[2].allocated_amount.amount, d("33.33"));
    freight.journal_entry.validate_balanced().unwrap();

    // Line 2 has WBS -> debited to 1330 Inventory Q-Stock!
    assert!(freight
        .journal_entry
        .lines
        .iter()
        .any(|l| l.account.as_str() == accounts::INVENTORY_Q_STOCK && l.debit == d("50.00")));
}

// ============================================================================
// 4. 3-Way Match Blocking Scenarios
// ============================================================================

#[test]
fn three_way_match_blocks_overbilling_and_price_or_amount_breaches() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = actor_with_role("buyer", Role::Buyer);
    let wh = actor_with_role("wh", Role::WarehouseOperator);

    let mut po = PurchaseOrder::draft(
        "PO-BLOCK-1",
        company.clone(),
        plant.clone(),
        VendorId::new("V-1"),
        Currency::USD,
        Currency::USD,
        d("1"),
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("P-MOTOR"),
            description: "Diaphragm pump".into(),
            ordered_qty: d("10"),
            received_qty: d("0"),
            invoiced_qty: d("0"),
            unit: Unit::Ea,
            unit_price: d("100.00"),
            weight_kg_per_unit: Some(d("1.2")),
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&buyer, &store, "w1").unwrap();
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-B1".into(),
            receipt_date: sample_date(),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("6"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &wh,
        &store,
        "w1",
    )
    .unwrap();

    let tol = MatchTolerance::new(d("0"), d("0.05"), d("20.00")).unwrap();

    // Case A: Billed 8 when only 6 received -> Blocked!
    let inv_over_qty = VendorInvoice {
        invoice_id: "INV-OVER-QTY".into(),
        company: company.clone(),
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-MOTOR"),
            invoiced_qty: d("8"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let res_a = three_way_match(&po, &inv_over_qty, &tol, "acct").unwrap();
    match res_a {
        ThreeWayMatchResult::Blocked { reasons, .. } => {
            assert!(reasons
                .iter()
                .any(|r| matches!(r, MatchBlockReason::BilledQtyExceedsReceived { .. })));
        }
        other => panic!("expected Blocked, got {other:?}"),
    }

    // Case B: Price +4% (within 5% pct), but 6 * $4 = $24 > $20 abs_amount cap -> Blocked!
    let inv_over_abs = VendorInvoice {
        invoice_id: "INV-OVER-ABS".into(),
        company: company.clone(),
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-MOTOR"),
            invoiced_qty: d("6"),
            invoiced_unit_price: d("104.00"),
            invoiced_amount: None,
        }],
    };
    let res_b = three_way_match(&po, &inv_over_abs, &tol, "acct").unwrap();
    match res_b {
        ThreeWayMatchResult::Blocked { reasons, .. } => {
            assert!(reasons
                .iter()
                .any(|r| matches!(r, MatchBlockReason::AmountVarianceExceedsTolerance { .. })));
        }
        other => panic!("expected Blocked, got {other:?}"),
    }

    // Case C: Price +10% (1 * $110 = $10 variance <= $20 abs, but 10% > 5% price_pct) -> Blocked!
    let inv_over_pct = VendorInvoice {
        invoice_id: "INV-OVER-PCT".into(),
        company: company.clone(),
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-MOTOR"),
            invoiced_qty: d("1"),
            invoiced_unit_price: d("110.00"),
            invoiced_amount: None,
        }],
    };
    let res_c = three_way_match(&po, &inv_over_pct, &tol, "acct").unwrap();
    match res_c {
        ThreeWayMatchResult::Blocked { reasons, .. } => {
            assert!(reasons
                .iter()
                .any(|r| matches!(r, MatchBlockReason::PriceVarianceExceedsTolerance { .. })));
        }
        other => panic!("expected Blocked, got {other:?}"),
    }

    // Case D: Exact match on 6 @ $100 -> Matched (zero PPV lines)!
    let inv_exact = VendorInvoice {
        invoice_id: "INV-EXACT".into(),
        company,
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-MOTOR"),
            invoiced_qty: d("6"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let res_d = three_way_match(&po, &inv_exact, &tol, "acct").unwrap();
    match res_d {
        ThreeWayMatchResult::Matched { journal_entry, .. } => {
            journal_entry.validate_balanced().unwrap();
            assert!(!journal_entry
                .lines
                .iter()
                .any(|l| l.account.as_str() == accounts::PURCHASE_PRICE_VARIANCE));
        }
        other => panic!("expected Matched, got {other:?}"),
    }
}

// ============================================================================
// 5. Property Tests (proptest)
// ============================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn prop_price_breaks_pack_rounding_and_moq_invariants(
        req_qty in 1i64..=500,
        pack in 1i64..=50,
        moq in 0i64..=100,
        p1_cents in 500i64..=2000,
        p2_discount in 0i64..=400,
        tier2_min in 20i64..=200,
    ) {
        let p2_cents = (p1_cents - p2_discount).max(1);
        let pir = PurchasingInfoRecord {
            id: "PIR-PROP".into(),
            vendor_id: VendorId::new("V-PROP"),
            part_id: PartId::new("P-PROP"),
            vendor_part_number: None,
            unit: Unit::Ea,
            currency: Currency::USD,
            price_breaks: vec![
                PriceBreak { min_qty: Decimal::ONE, unit_price: Decimal::new(p1_cents, 2) },
                PriceBreak { min_qty: Decimal::from(tier2_min), unit_price: Decimal::new(p2_cents, 2) },
            ],
            pack_size: Decimal::from(pack),
            moq: Decimal::from(moq),
            lead_days: 7,
            preferred_rank: 1,
            country: "US".into(),
            tax_id: None,
            valid_from: None,
            valid_to: None,
            active: true,
        };

        let req = Decimal::from(req_qty);
        let order_qty = pir.order_qty_for(req).unwrap();
        prop_assert!(order_qty >= req);
        prop_assert!(order_qty >= Decimal::from(moq));
        prop_assert_eq!(order_qty % Decimal::from(pack), Decimal::ZERO);
        // Never over-rounds by a full pack beyond floor.
        let floor = req.max(Decimal::from(moq)).max(Decimal::ONE);
        prop_assert!(order_qty - floor < Decimal::from(pack));

        let unit_price = pir.unit_price_for(order_qty).unwrap();
        if order_qty >= Decimal::from(tier2_min) {
            prop_assert_eq!(unit_price.amount, Decimal::new(p2_cents, 2));
        } else {
            prop_assert_eq!(unit_price.amount, Decimal::new(p1_cents, 2));
        }
    }

    #[test]
    fn prop_landed_cost_exact_penny_conservation_and_balanced_journal(
        charge_cents in 0i64..=5_000_000,
        line_specs in prop::collection::vec((1i64..=500, 100i64..=200_000, 1i64..=5000, any::<bool>()), 1..=10),
        basis_idx in 0usize..3,
        fx_bps in 5000i64..=25000,
    ) {
        let basis = match basis_idx {
            0 => AllocationBasis::ByValue,
            1 => AllocationBasis::ByWeight,
            _ => AllocationBasis::ByQuantity,
        };
        let targets: Vec<LandedCostTargetLine> = line_specs
            .into_iter()
            .enumerate()
            .map(|(i, (qty, val_cents, wt_grams, is_eto))| LandedCostTargetLine {
                gr_id: "GR-P".into(),
                po_id: "PO-P".into(),
                po_line_no: (i as u32) + 1,
                part_id: PartId::new(format!("P-{i}")),
                lot_id: None,
                wbs_id: if is_eto { Some(WbsId::new("WBS-P")) } else { None },
                quantity: Decimal::from(qty),
                line_value: Decimal::new(val_cents, 2),
                total_weight_kg: Decimal::new(wt_grams, 3),
            })
            .collect();

        let charge = LandedCostCharge {
            id: "LC-PROP".into(),
            cost_type: LandedCostType::Tariff,
            description: "Proptest landed charge".into(),
            amount: Money::from_minor(charge_cents, Currency::EUR),
            basis,
            vendor_id: None,
            credit_account: None,
        };
        let ctx = LandedCostPostingContext {
            company: CompanyCode::new("US01"),
            posting_date: sample_date(),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::new(fx_bps, 4),
            posted_by: "prop".into(),
        };

        let res = allocate_landed_cost(&charge, &targets, &ctx).unwrap();
        let alloc_sum: Decimal = res.allocations.iter().map(|a| a.allocated_amount.amount).sum();
        prop_assert_eq!(alloc_sum, charge.amount.amount);
        for a in &res.allocations {
            prop_assert!(a.allocated_amount.amount >= Decimal::ZERO);
        }
        prop_assert!(res.journal_entry.validate_balanced().is_ok());
    }

    #[test]
    fn prop_three_way_match_ppv_journal_always_balances(
        po_qty in 1i64..=100,
        recv_ratio in 1i64..=100,
        inv_ratio in 1i64..=100,
        po_price_cents in 100i64..=50_000,
        delta_bps in -400i64..=400, // -4%..+4%
        fx_bps in 8000i64..=15000,
    ) {
        let store = InMemoryEventStore::new();
        let company = CompanyCode::new("US01");
        let plant = PlantId::new("US-01");
        let buyer = actor_with_role("b", Role::Buyer);
        let wh = actor_with_role("w", Role::WarehouseOperator);

        let recv_qty = ((po_qty * recv_ratio) / 100).max(1).min(po_qty);
        let inv_qty = ((recv_qty * inv_ratio) / 100).max(1).min(recv_qty);
        let po_price = Decimal::new(po_price_cents, 2);
        let inv_price = (po_price * (Decimal::ONE + Decimal::new(delta_bps, 4))).round_dp(2);

        let mut po = PurchaseOrder::draft(
            "PO-PROP",
            company.clone(),
            plant.clone(),
            VendorId::new("V-P"),
            Currency::EUR,
            Currency::USD,
            Decimal::new(fx_bps, 4),
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::new("PART-P"),
                description: "Prop part".into(),
                ordered_qty: Decimal::from(po_qty),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: po_price,
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: None,
            }],
            &buyer,
            &store,
            "w1",
        ).unwrap();
        po.approve(&buyer, &store, "w1").unwrap();
        let (_gr, gr_je) = po.receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-P1".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: Decimal::from(recv_qty),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &wh,
            &store,
            "w1",
        ).unwrap();
        prop_assert!(gr_je.validate_balanced().is_ok());

        let inv = VendorInvoice {
            invoice_id: "INV-P1".into(),
            company,
            vendor_id: VendorId::new("V-P"),
            po_id: po.id.clone(),
            invoice_date: sample_date(),
            posting_date: sample_date(),
            currency: Currency::EUR,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::new(fx_bps, 4),
            lines: vec![VendorInvoiceLine {
                line_no: 1,
                po_line_no: 1,
                part_id: PartId::new("PART-P"),
                invoiced_qty: Decimal::from(inv_qty),
                invoiced_unit_price: inv_price,
                invoiced_amount: None,
            }],
        };

        // Generous tolerance so any +/-4% delta passes into Matched or MatchedWithVariance.
        let tol = MatchTolerance::new(Decimal::ZERO, d("0.05"), d("1000000")).unwrap();
        let res = three_way_match(&po, &inv, &tol, "acct").unwrap();
        match res {
            ThreeWayMatchResult::Matched { journal_entry, .. }
            | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => {
                prop_assert!(journal_entry.validate_balanced().is_ok());
            }
            ThreeWayMatchResult::Blocked { reasons, .. } => {
                prop_assert!(false, "unexpected block: {:?}", reasons);
            }
        }
    }
}
