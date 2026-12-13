use chrono::{NaiveDate, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;

use bomcad_erp_core::{
    accounts, AccountCode, Actor, CompanyCode, Currency, ErpError, EventStore, FxTable,
    InMemoryEventStore, LotId, Money, PartId, PlantId, Role, Unit, VendorId, WbsId,
};
use bomcad_procure::{
    allocate_landed_cost, allocate_landed_costs, best_source_for,
    capitalize_landed_cost_to_receipt, convert_rfq_to_po, match_and_post_vendor_invoice,
    match_landed_cost_invoice, rank_sources_for, section_301_tariff_charge, three_way_match,
    AllocationBasis, GoodsReceiptLineInput, GoodsReceiptRequest, LandedCostCharge,
    LandedCostInvoice, LandedCostPostingContext, LandedCostTargetLine, LandedCostType,
    MatchBlockReason, MatchTolerance, PoLine, PoLineUpdate, PoStatus, PriceBreak, PurchaseOrder,
    PurchaseOrderUpdate, PurchaseRequisition, PurchaseRequisitionLine, PurchaseRequisitionStatus,
    PurchasingInfoRecord, Rfq, RfqLine, RfqStatus, SourcingCatalog, ThreeWayMatchResult, Vendor,
    VendorInvoice, VendorInvoiceLine, VendorQuote, VendorQuoteLine,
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

// ============================================================================
// Wave 8 Pass 1 Permanent Regression Tests (RT1-P1-02, RT1-P1-03)
// ============================================================================

#[test]
fn rt1_p1_02_landed_cost_largest_remainder_never_produces_negative_shares() {
    let targets: Vec<LandedCostTargetLine> = (1..=5)
        .map(|i| LandedCostTargetLine {
            gr_id: "GR-SMALL".into(),
            po_id: "PO-SMALL".into(),
            po_line_no: i,
            part_id: PartId::new(format!("P-{i}")),
            quantity: d("1"),
            line_value: d("100.00"),
            total_weight_kg: d("1"),
            lot_id: None,
            wbs_id: None,
        })
        .collect();

    // Case 1: $0.03 USD across 5 equal lines (formerly dumped -0.02 onto largest_idx -> -0.01!).
    let res_usd = allocate_landed_cost(
        &LandedCostCharge {
            id: "LC-USD-003".into(),
            cost_type: LandedCostType::Freight,
            description: "Tiny USD freight".into(),
            amount: Money::new(d("0.03"), Currency::USD),
            basis: AllocationBasis::ByValue,
            vendor_id: None,
            credit_account: None,
        },
        &targets,
        &LandedCostPostingContext {
            company: CompanyCode::new("US01"),
            posting_date: sample_date(),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            posted_by: "acct".into(),
        },
    )
    .unwrap();
    res_usd.journal_entry.validate_balanced().unwrap();
    assert!(res_usd.allocations.iter().all(|a| a.allocated_amount.amount >= Decimal::ZERO));
    let sum_usd: Decimal = res_usd.allocations.iter().map(|a| a.allocated_amount.amount).sum();
    assert_eq!(sum_usd, d("0.03"));

    // Case 2: 3 JPY across 5 equal lines + FX conversion to USD.
    let res_jpy = allocate_landed_cost(
        &LandedCostCharge {
            id: "LC-JPY-3".into(),
            cost_type: LandedCostType::CustomsDuty,
            description: "Tiny JPY duty".into(),
            amount: Money::new(d("3"), Currency::JPY),
            basis: AllocationBasis::ByValue,
            vendor_id: None,
            credit_account: None,
        },
        &targets,
        &LandedCostPostingContext {
            company: CompanyCode::new("US01"),
            posting_date: sample_date(),
            functional_currency: Currency::USD,
            fx_rate_to_functional: d("0.0067"),
            posted_by: "acct".into(),
        },
    )
    .unwrap();
    res_jpy.journal_entry.validate_balanced().unwrap();
    assert!(res_jpy.allocations.iter().all(|a| a.allocated_amount.amount >= Decimal::ZERO));
    let sum_jpy: Decimal = res_jpy.allocations.iter().map(|a| a.allocated_amount.amount).sum();
    assert_eq!(sum_jpy, d("3"));

    // Case 3: $0.60 across 100 equal lines.
    let hundred: Vec<LandedCostTargetLine> = (1..=100)
        .map(|i| LandedCostTargetLine {
            gr_id: "GR-100".into(),
            po_id: "PO-100".into(),
            po_line_no: i,
            part_id: PartId::new(format!("H-{i}")),
            quantity: d("1"),
            line_value: d("10.00"),
            total_weight_kg: Decimal::ZERO,
            lot_id: None,
            wbs_id: None,
        })
        .collect();
    let res_100 = allocate_landed_cost(
        &LandedCostCharge {
            id: "LC-100".into(),
            cost_type: LandedCostType::Brokerage,
            description: "100-line split".into(),
            amount: Money::new(d("0.60"), Currency::USD),
            basis: AllocationBasis::ByValue,
            vendor_id: None,
            credit_account: None,
        },
        &hundred,
        &LandedCostPostingContext {
            company: CompanyCode::new("US01"),
            posting_date: sample_date(),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            posted_by: "acct".into(),
        },
    )
    .unwrap();
    res_100.journal_entry.validate_balanced().unwrap();
    assert!(res_100.allocations.iter().all(|a| a.allocated_amount.amount >= Decimal::ZERO));
    let sum_100: Decimal = res_100.allocations.iter().map(|a| a.allocated_amount.amount).sum();
    assert_eq!(sum_100, d("0.60"));
}

#[test]
fn rt1_p1_03_gr_ir_clears_exact_zero_across_fx_partial_rounding_qty_tol_and_blocks_dup_invoice() {
    let store = InMemoryEventStore::new();
    let buyer = actor_with_role("buyer", Role::Buyer);
    let wh = actor_with_role("wh", Role::WarehouseOperator);
    let acct = actor_with_role("acct", Role::Accountant);
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");

    let net_fn_acct = |jes: &[&bomcad_erp_core::JournalEntry], code: &str| -> Decimal {
        jes.iter()
            .flat_map(|je| je.lines.iter())
            .filter(|l| l.account.as_str() == code)
            .map(|l| l.functional_debit - l.functional_credit)
            .sum()
    };

    // 1) FX residual: PO 100 ea @ 10.00 EUR, GR @ fx=1.08 ($1,080), invoice @ fx=1.12 ($1,120).
    let mut po_fx = PurchaseOrder::draft(
        "PO-FX-GRIR",
        co.clone(),
        plant.clone(),
        VendorId::new("V-EU"),
        Currency::EUR,
        Currency::USD,
        d("1.08"),
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("EU-PART"),
            description: "EU part".into(),
            ordered_qty: d("100"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("10.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po_fx.approve(&buyer, &store, "w1").unwrap();
    let (_gr, gr_je) = po_fx
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-FX-1".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: Some(d("1.08")),
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("100"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &wh,
            &store,
            "w1",
        )
        .unwrap();

    let inv_fx = VendorInvoice {
        invoice_id: "INV-FX-1".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-EU"),
        po_id: po_fx.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::EUR,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1.12"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("EU-PART"),
            invoiced_qty: d("100"),
            invoiced_unit_price: d("10.00"),
            invoiced_amount: None,
        }],
    };
    let match_fx = match_and_post_vendor_invoice(
        &mut po_fx,
        &inv_fx,
        &MatchTolerance::strict(),
        &acct,
        &store,
        "w1",
    )
    .unwrap();
    let inv_je = match &match_fx {
        ThreeWayMatchResult::Matched { journal_entry, .. }
        | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => journal_entry,
        ThreeWayMatchResult::Blocked { reasons, .. } => panic!("unexpected block: {reasons:?}"),
    };
    // GL 2110 must clear to exact $0.00 USD and $40.00 FX loss routed to 6100!
    assert_eq!(net_fn_acct(&[&gr_je, inv_je], accounts::GR_IR_CLEARING), Decimal::ZERO);
    assert_eq!(net_fn_acct(&[&gr_je, inv_je], accounts::FX_REALIZED_GAIN_LOSS), d("40.00"));

    // 4) Duplicate invoice_id match on the same PO must be rejected!
    let dup_err = match_and_post_vendor_invoice(
        &mut po_fx,
        &inv_fx,
        &MatchTolerance::new(d("1.0"), d("0.1"), d("10000")).unwrap(),
        &acct,
        &store,
        "w1",
    )
    .unwrap_err();
    assert!(matches!(dup_err, ErpError::Validation(_)));

    // 2) Partial GR penny rounding: PO 3 ea @ $10.335 USD, 3 partial GRs of 1 ea ($10.34*3=$31.02),
    // 1 invoice for 3 ea ($31.00) -> 2110 clears to exact $0.00, -$0.02 routed to 5100 PPV.
    let mut po_rnd = PurchaseOrder::draft(
        "PO-RND-GRIR",
        co.clone(),
        plant.clone(),
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("RND-PART"),
            description: "Fractional price part".into(),
            ordered_qty: d("3"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("10.335"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po_rnd.approve(&buyer, &store, "w1").unwrap();
    let mut gr_jes = Vec::new();
    for i in 1..=3 {
        let (_, je) = po_rnd
            .receive_goods(
                GoodsReceiptRequest {
                    gr_id: format!("GR-RND-{i}"),
                    receipt_date: sample_date(),
                    delivery_note: None,
                    fx_rate_to_functional: None,
                    lines: vec![GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: d("1"),
                        lot_id: None,
                        storage_location: None,
                    }],
                },
                &wh,
                &store,
                "w1",
            )
            .unwrap();
        gr_jes.push(je);
    }
    let inv_rnd = VendorInvoice {
        invoice_id: "INV-RND-1".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-US"),
        po_id: po_rnd.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("RND-PART"),
            invoiced_qty: d("3"),
            invoiced_unit_price: d("10.335"),
            invoiced_amount: None,
        }],
    };
    let match_rnd = match_and_post_vendor_invoice(
        &mut po_rnd,
        &inv_rnd,
        &MatchTolerance::strict(),
        &acct,
        &store,
        "w1",
    )
    .unwrap();
    let inv_rnd_je = match &match_rnd {
        ThreeWayMatchResult::Matched { journal_entry, .. }
        | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => journal_entry,
        ThreeWayMatchResult::Blocked { reasons, .. } => panic!("unexpected block: {reasons:?}"),
    };
    let all_rnd: Vec<&bomcad_erp_core::JournalEntry> = gr_jes
        .iter()
        .chain(std::iter::once(inv_rnd_je))
        .collect();
    assert_eq!(net_fn_acct(&all_rnd, accounts::GR_IR_CLEARING), Decimal::ZERO);
    assert_eq!(net_fn_acct(&all_rnd, accounts::PURCHASE_PRICE_VARIANCE), d("-0.02"));

    // 3) Qty tolerance overbill (10.5 invoiced vs 10 received): 2110 still clears to exact $0.00!
    let mut po_qty = PurchaseOrder::draft(
        "PO-QTY-TOL",
        co.clone(),
        plant,
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("QTY-PART"),
            description: "Bulk part".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("10.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po_qty.approve(&buyer, &store, "w1").unwrap();
    let (_, gr_qty_je) = po_qty
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-QTY-1".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("10"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &wh,
            &store,
            "w1",
        )
        .unwrap();
    let inv_qty = VendorInvoice {
        invoice_id: "INV-QTY-1".into(),
        company: co,
        vendor_id: VendorId::new("V-US"),
        po_id: po_qty.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("QTY-PART"),
            invoiced_qty: d("10.5"),
            invoiced_unit_price: d("10.00"),
            invoiced_amount: None,
        }],
    };
    let match_qty = match_and_post_vendor_invoice(
        &mut po_qty,
        &inv_qty,
        &MatchTolerance::new(d("0.10"), Decimal::ZERO, d("10.00")).unwrap(),
        &acct,
        &store,
        "w1",
    )
    .unwrap();
    let inv_qty_je = match &match_qty {
        ThreeWayMatchResult::Matched { journal_entry, .. }
        | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => journal_entry,
        ThreeWayMatchResult::Blocked { reasons, .. } => panic!("unexpected block: {reasons:?}"),
    };
    assert_eq!(net_fn_acct(&[&gr_qty_je, inv_qty_je], accounts::GR_IR_CLEARING), Decimal::ZERO);
    assert_eq!(net_fn_acct(&[&gr_qty_je, inv_qty_je], accounts::PURCHASE_PRICE_VARIANCE), d("5.00"));
}

// ============================================================================
// Wave 8 Pass 2 Permanent Regression Tests
// ============================================================================

#[test]
fn rt1_p2_p0_04_closed_period_and_same_currency_fx_guards_in_po_and_match3() {
    use bomcad_erp_core::{EventEnvelope, EventStore, FiscalPeriod, PeriodStatus};

    let store = InMemoryEventStore::new();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = Actor {
        id: "buyer".into(),
        display_name: "buyer".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let mut po = PurchaseOrder::draft(
        "PO-LOCK-1",
        co.clone(),
        plant.clone(),
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("PART-LOCK"),
            description: "Locked part".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("50.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&buyer, &store, "w1").unwrap();

    // Same-currency PO MUST reject fx_rate != 1 in receive_goods (even in open period).
    let fx_err = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-BAD-FX".into(),
                receipt_date: NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
                delivery_note: None,
                fx_rate_to_functional: Some(d("1.50")),
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("10"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &buyer,
            &store,
            "w1",
        )
        .unwrap_err();
    assert!(matches!(fx_err, ErpError::Validation(_)));

    // Close 2026-01 -> receive_goods in 2026-01 MUST fail with ClosedPeriod and leave PO untouched!
    store
        .append(&[EventEnvelope::new(
            co.clone(),
            None,
            "admin",
            "fin",
            "period",
            FiscalPeriod::new(2026, 1).unwrap().key(),
            "period.closed",
            serde_json::json!({ "period": { "year": 2026, "period": 1 }, "status": PeriodStatus::Closed }),
        )])
        .unwrap();

    let gr_closed_err = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-CLOSED-JAN".into(),
                receipt_date: NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("10"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &buyer,
            &store,
            "w1",
        )
        .unwrap_err();
    assert!(matches!(gr_closed_err, ErpError::ClosedPeriod { .. }));
    assert_eq!(po.status, PoStatus::Approved);

    // Receive cleanly in open 2026-02, then attempt match_and_post_vendor_invoice into closed 2026-01 -> MUST fail!
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-OPEN-FEB".into(),
            receipt_date: NaiveDate::from_ymd_opt(2026, 2, 10).unwrap(),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("10"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &buyer,
        &store,
        "w1",
    )
    .unwrap();

    let inv_closed = VendorInvoice {
        invoice_id: "INV-CLOSED-JAN".into(),
        company: co,
        vendor_id: VendorId::new("V-US"),
        po_id: po.id.clone(),
        invoice_date: NaiveDate::from_ymd_opt(2026, 1, 20).unwrap(),
        posting_date: NaiveDate::from_ymd_opt(2026, 1, 20).unwrap(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("PART-LOCK"),
            invoiced_qty: d("10"),
            invoiced_unit_price: d("50.00"),
            invoiced_amount: None,
        }],
    };
    let inv_err = match_and_post_vendor_invoice(
        &mut po,
        &inv_closed,
        &MatchTolerance::strict(),
        &buyer,
        &store,
        "w1",
    )
    .unwrap_err();
    assert!(matches!(inv_err, ErpError::ClosedPeriod { .. }));
    assert_eq!(po.lines[0].invoiced_qty, Decimal::ZERO);
}

#[test]
fn rt1_p2_p1_01_telescoping_partial_invoices_qty_tol_across_partial_grs_and_fn_ccy_guard() {
    let store = InMemoryEventStore::new();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let actor = Actor {
        id: "all".into(),
        display_name: "all".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let net_fn_acct = |entries: &[&bomcad_erp_core::JournalEntry], code: &str| -> Decimal {
        entries
            .iter()
            .flat_map(|je| je.lines.iter())
            .filter(|l| l.account.as_str() == code)
            .fold(Decimal::ZERO, |acc, l| acc + l.functional_debit - l.functional_credit)
    };

    // A) 5 Ea @ $0.204 -> single GR of 5 credits 2110 $1.02; 5 partial invoices of 1 Ea each must clear exact $1.02 (0.00 residual).
    let mut po_a = PurchaseOrder::draft(
        "PO-TELESCOPE",
        co.clone(),
        plant.clone(),
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("SCREW"),
            description: "M3 screw".into(),
            ordered_qty: d("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("0.204"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &actor,
        &store,
        "w1",
    )
    .unwrap();
    po_a.approve(&actor, &store, "w1").unwrap();
    let (_, gr_a_je) = po_a
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-TEL-1".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("5"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &actor,
            &store,
            "w1",
        )
        .unwrap();

    let mut inv_a_jes = Vec::new();
    for i in 1..=5 {
        let inv = VendorInvoice {
            invoice_id: format!("INV-TEL-{i}"),
            company: co.clone(),
            vendor_id: VendorId::new("V-US"),
            po_id: po_a.id.clone(),
            invoice_date: sample_date(),
            posting_date: sample_date(),
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            lines: vec![VendorInvoiceLine {
                line_no: 1,
                po_line_no: 1,
                part_id: PartId::new("SCREW"),
                invoiced_qty: d("1"),
                invoiced_unit_price: d("0.204"),
                invoiced_amount: None,
            }],
        };
        let res = match_and_post_vendor_invoice(
            &mut po_a,
            &inv,
            &MatchTolerance::strict(),
            &actor,
            &store,
            "w1",
        )
        .unwrap();
        let je = match res {
            ThreeWayMatchResult::Matched { journal_entry, .. }
            | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => journal_entry,
            ThreeWayMatchResult::Blocked { reasons, .. } => panic!("unexpected block: {reasons:?}"),
        };
        inv_a_jes.push(je);
    }
    let refs_a: Vec<&bomcad_erp_core::JournalEntry> = std::iter::once(&gr_a_je)
        .chain(inv_a_jes.iter())
        .collect();
    assert_eq!(net_fn_acct(&refs_a, accounts::GR_IR_CLEARING), Decimal::ZERO);

    // B) Qty tolerance across partial GRs: 10 Ea @ $100, qty_pct=0.20 ->
    //    GR-1=5 ($500), INV-1=6 ($600 -> $500 GR/IR + $100 PPV), GR-2=5 ($500), INV-2=4 ($400)
    //    -> 2110 GR/IR == 0.00 AND 5100 PPV == 0.00!
    let mut po_b = PurchaseOrder::draft(
        "PO-QTY-SPLIT",
        co.clone(),
        plant,
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("MOTOR-100"),
            description: "Motor".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &actor,
        &store,
        "w1",
    )
    .unwrap();
    po_b.approve(&actor, &store, "w1").unwrap();
    let tol_b = MatchTolerance::new(d("0.20"), Decimal::ZERO, d("200.00")).unwrap();

    let (_, gr1_je) = po_b
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-SP-1".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("5"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &actor,
            &store,
            "w1",
        )
        .unwrap();
    let inv1 = VendorInvoice {
        invoice_id: "INV-SP-1".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-US"),
        po_id: po_b.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("MOTOR-100"),
            invoiced_qty: d("6"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let inv1_je = match match_and_post_vendor_invoice(&mut po_b, &inv1, &tol_b, &actor, &store, "w1").unwrap() {
        ThreeWayMatchResult::Matched { journal_entry, .. }
        | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => journal_entry,
        ThreeWayMatchResult::Blocked { reasons, .. } => panic!("unexpected block: {reasons:?}"),
    };

    let (_, gr2_je) = po_b
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-SP-2".into(),
                receipt_date: sample_date(),
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("5"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &actor,
            &store,
            "w1",
        )
        .unwrap();
    let inv2 = VendorInvoice {
        invoice_id: "INV-SP-2".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-US"),
        po_id: po_b.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("MOTOR-100"),
            invoiced_qty: d("4"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let inv2_je = match match_and_post_vendor_invoice(&mut po_b, &inv2, &tol_b, &actor, &store, "w1").unwrap() {
        ThreeWayMatchResult::Matched { journal_entry, .. }
        | ThreeWayMatchResult::MatchedWithVariance { journal_entry, .. } => journal_entry,
        ThreeWayMatchResult::Blocked { reasons, .. } => panic!("unexpected block: {reasons:?}"),
    };
    let refs_b = [&gr1_je, &inv1_je, &gr2_je, &inv2_je];
    assert_eq!(net_fn_acct(&refs_b, accounts::GR_IR_CLEARING), Decimal::ZERO);
    assert_eq!(net_fn_acct(&refs_b, accounts::PURCHASE_PRICE_VARIANCE), Decimal::ZERO);

    // C) Mismatched invoice.functional_currency != po.functional_currency AND same-ccy fx != 1 rejected.
    let bad_fn = VendorInvoice {
        invoice_id: "INV-BAD-FN".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-US"),
        po_id: po_b.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::EUR,
        fx_rate_to_functional: d("0.90"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("MOTOR-100"),
            invoiced_qty: d("1"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    assert!(matches!(
        three_way_match(&po_b, &bad_fn, &MatchTolerance::strict(), "acct"),
        Err(ErpError::CurrencyMismatch {
            expected: Currency::USD,
            actual: Currency::EUR
        })
    ));

    let bad_fx = VendorInvoice {
        invoice_id: "INV-BAD-FX".into(),
        company: co,
        vendor_id: VendorId::new("V-US"),
        po_id: po_b.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: d("1.25"),
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("MOTOR-100"),
            invoiced_qty: d("1"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    assert!(matches!(
        three_way_match(&po_b, &bad_fx, &MatchTolerance::strict(), "acct"),
        Err(ErpError::Validation(_))
    ));
}

#[test]
fn rt1_p2_p1_08_forked_stores_do_not_leak_matched_invoice_ids_via_global_cache() {
    let store_a = InMemoryEventStore::new();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let actor = Actor {
        id: "fork-user".into(),
        display_name: "fork-user".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let mut po_a = PurchaseOrder::draft(
        "PO-FORK-1",
        co.clone(),
        plant,
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("FORK-PART"),
            description: "Fork part".into(),
            ordered_qty: d("5"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("20.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &actor,
        &store_a,
        "w1",
    )
    .unwrap();
    po_a.approve(&actor, &store_a, "w1").unwrap();
    po_a.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-FORK-1".into(),
            receipt_date: sample_date(),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("5"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &actor,
        &store_a,
        "w1",
    )
    .unwrap();

    // Fork store_b BEFORE matching INV-FORK-1 in store_a.
    let store_b = InMemoryEventStore::fork_from(&store_a).unwrap();

    let inv = VendorInvoice {
        invoice_id: "INV-FORK-1".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-US"),
        po_id: "PO-FORK-1".into(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("FORK-PART"),
            invoiced_qty: d("5"),
            invoiced_unit_price: d("20.00"),
            invoiced_amount: None,
        }],
    };
    match_and_post_vendor_invoice(&mut po_a, &inv, &MatchTolerance::strict(), &actor, &store_a, "w1")
        .unwrap();

    // Matching the exact same INV-FORK-1 in isolated store_b MUST succeed!
    let mut po_b = PurchaseOrder::replay_from_store_for_company(&store_b, &co, "PO-FORK-1").unwrap();
    let res_b =
        match_and_post_vendor_invoice(&mut po_b, &inv, &MatchTolerance::strict(), &actor, &store_b, "w1")
            .unwrap();
    assert!(matches!(res_b, ThreeWayMatchResult::Matched { .. }));
}

#[test]
fn rt5_p2_p1_05_sourcing_selects_strictly_cheaper_higher_price_break_tier() {
    let mut catalog = SourcingCatalog::new();
    let v_bambu = make_vendor("V-BAMBU", "Bambu Lab", "US", Currency::USD, 1);
    catalog.vendors.insert(v_bambu.id.clone(), v_bambu);
    let pir = PurchasingInfoRecord {
        id: "PIR-PETG-CLEAR".into(),
        vendor_id: VendorId::new("V-BAMBU"),
        part_id: PartId::new("petg-clear"),
        vendor_part_number: Some("PETG-HF-CLR".into()),
        unit: Unit::Roll,
        currency: Currency::USD,
        price_breaks: vec![
            PriceBreak { min_qty: d("1"), unit_price: d("15.99") },
            PriceBreak { min_qty: d("2"), unit_price: d("15.1905") },
            PriceBreak { min_qty: d("4"), unit_price: d("14.391") },
            PriceBreak { min_qty: d("6"), unit_price: d("13.5915") },
            PriceBreak { min_qty: d("10"), unit_price: d("11.193") },
        ],
        pack_size: Decimal::ONE,
        moq: Decimal::ONE,
        lead_days: 5,
        preferred_rank: 1,
        country: "US".into(),
        tax_id: None,
        valid_from: None,
        valid_to: None,
        active: true,
    };
    catalog.pirs.insert(pir.id.clone(), pir);

    let best = catalog
        .best_source_for(&PartId::new("petg-clear"), d("9"), None, None, sample_date())
        .unwrap();
    assert_eq!(best.order_qty, d("10"));
    assert_eq!(best.unit_price.amount, d("11.193"));
    assert_eq!(best.extended_cost.amount, d("111.93"));
}

#[test]
fn rt4_p2_p0_02_match3_abs_amount_caps_quantity_overbill_ppv() {
    let store = InMemoryEventStore::new();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let actor = Actor {
        id: "buyer".into(),
        display_name: "buyer".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let mut po = PurchaseOrder::draft(
        "PO-QTY-ABS-CAP",
        co.clone(),
        plant,
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            description: "Gearmotor".into(),
            ordered_qty: d("4"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("950.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &actor,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&actor, &store, "w1").unwrap();
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-QTY-ABS-1".into(),
            receipt_date: sample_date(),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("4"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &actor,
        &store,
        "w1",
    )
    .unwrap();

    // Invoice bills qty=40 ($38,000) against qty=4 received ($3,800) at exact PO unit price $950.
    // Even if qty_pct is huge, `abs_amount = $50.00` MUST cap the $34,200 quantity-overbill PPV!
    let inv = VendorInvoice {
        invoice_id: "INV-QTY-OVERBILL".into(),
        company: co,
        vendor_id: VendorId::new("V-US"),
        po_id: po.id.clone(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("VT-MTR-IEC132"),
            invoiced_qty: d("40"),
            invoiced_unit_price: d("950.00"),
            invoiced_amount: None,
        }],
    };
    let wide_qty_tol = MatchTolerance::new(d("100"), d("0.05"), d("50.00")).unwrap();
    let res = three_way_match(&po, &inv, &wide_qty_tol, "acct").unwrap();
    match res {
        ThreeWayMatchResult::Blocked { reasons, .. } => {
            assert!(
                reasons
                    .iter()
                    .any(|r| matches!(r, MatchBlockReason::AmountVarianceExceedsTolerance { .. })),
                "expected AmountVarianceExceedsTolerance for $34,200 qty overbill PPV, got {reasons:?}"
            );
        }
        other => panic!("expected Blocked on $34,200 qty overbill PPV vs $50 abs cap, got {other:?}"),
    }
}

// ============================================================================
// Wave 8 Pass 3 Permanent Regression Tests (RT1-P3-P0-05, RT1-P3-P1-01, RT5-P3-P0-03)
// ============================================================================

#[test]
fn rt1_p3_p0_05_landed_cost_large_charge_and_weights_never_panic() {
    let targets = vec![
        LandedCostTargetLine {
            gr_id: "GR-BIG-1".into(),
            po_id: "PO-BIG-1".into(),
            po_line_no: 1,
            part_id: PartId::new("BIG-A"),
            quantity: d("1000"),
            line_value: d("10000000000000.00"),
            total_weight_kg: d("1000"),
            lot_id: None,
            wbs_id: None,
        },
        LandedCostTargetLine {
            gr_id: "GR-BIG-1".into(),
            po_id: "PO-BIG-1".into(),
            po_line_no: 2,
            part_id: PartId::new("BIG-B"),
            quantity: d("1000"),
            line_value: d("10000000000000.00"),
            total_weight_kg: d("1000"),
            lot_id: None,
            wbs_id: None,
        },
    ];
    let charge = LandedCostCharge {
        id: "LC-BIG".into(),
        cost_type: LandedCostType::Freight,
        description: "Large freight".into(),
        amount: Money::new(d("100000000000000.00"), Currency::USD),
        basis: AllocationBasis::ByValue,
        vendor_id: None,
        credit_account: None,
    };
    let ctx = LandedCostPostingContext {
        company: CompanyCode::new("US01"),
        posting_date: sample_date(),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        posted_by: "acct".into(),
    };
    let res = allocate_landed_cost(&charge, &targets, &ctx).unwrap();
    assert_eq!(res.allocations.len(), 2);
    assert_eq!(res.allocations[0].allocated_amount.amount, d("50000000000000.00"));
    assert_eq!(res.allocations[1].allocated_amount.amount, d("50000000000000.00"));
    assert!(res.journal_entry.validate_balanced().is_ok());

    // Genuine Decimal overflow (e.g. Decimal::MAX charge scaled to cents) must return Err, not panic.
    let overflow_charge = LandedCostCharge {
        id: "LC-MAX".into(),
        cost_type: LandedCostType::Freight,
        description: "Overflow".into(),
        amount: Money::new(Decimal::MAX, Currency::USD),
        basis: AllocationBasis::ByValue,
        vendor_id: None,
        credit_account: None,
    };
    assert!(matches!(
        allocate_landed_cost(&overflow_charge, &targets, &ctx),
        Err(bomcad_erp_core::ErpError::Validation(_))
    ));
}

#[test]
fn rt1_p3_p1_01_po_replay_from_store_does_not_double_count_cleared_gr_qty() {
    let store = InMemoryEventStore::new();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let actor = Actor {
        id: "admin".into(),
        display_name: "Admin".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    let mut po = PurchaseOrder::draft(
        "PO-5A",
        co.clone(),
        plant,
        VendorId::new("V-US"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("P-5A"),
            description: "Part 5A".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &actor,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&actor, &store, "w1").unwrap();
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-5A".into(),
            receipt_date: sample_date(),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("10"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &actor,
        &store,
        "w1",
    )
    .unwrap();

    // Match partial INV-1 for 5 Ea.
    let inv1 = VendorInvoice {
        invoice_id: "INV-5A-1".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-US"),
        po_id: "PO-5A".into(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-5A"),
            invoiced_qty: d("5"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let m1 = match_and_post_vendor_invoice(
        &mut po,
        &inv1,
        &MatchTolerance::strict(),
        &actor,
        &store,
        "w1",
    )
    .unwrap();
    assert!(matches!(m1, ThreeWayMatchResult::Matched { .. }));

    // Call read-only replay_from_store MULTIPLE times!
    let replayed1 = PurchaseOrder::replay_from_store(&store, "PO-5A").unwrap();
    let replayed2 = PurchaseOrder::replay_from_store(&store, "PO-5A").unwrap();

    // Now pure three_way_match for the remaining 5 Ea MUST return Matched with $500 GR/IR clearing and $0 PPV!
    let inv2 = VendorInvoice {
        invoice_id: "INV-5A-2".into(),
        company: co,
        vendor_id: VendorId::new("V-US"),
        po_id: "PO-5A".into(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-5A"),
            invoiced_qty: d("5"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    for candidate in [&replayed1, &replayed2] {
        match three_way_match(candidate, &inv2, &MatchTolerance::strict(), "admin").unwrap() {
            ThreeWayMatchResult::Matched { lines, .. } => {
                assert_eq!(lines[0].gr_ir_clearing_amount.amount, d("500.00"));
                assert_eq!(lines[0].price_variance.amount, Decimal::ZERO);
            }
            other => panic!("expected Matched for remaining 5 Ea after replay_from_store, got {other:?}"),
        }
    }
}

#[test]
fn rt5_p3_p0_03_sourcing_order_qty_and_rank_reject_decimal_overflow_without_panicking() {
    let vendor = Vendor {
        id: VendorId::new("V-OVR"),
        name: "Overflow Vendor".into(),
        country: "US".into(),
        tax_id: None,
        default_currency: Currency::USD,
        payment_terms: "Net30".into(),
        preferred_rank: 1,
        active: true,
        email: None,
        notes: None,
    };
    let pir_small_pack = PurchasingInfoRecord {
        id: "PIR-OVR-PACK".into(),
        vendor_id: VendorId::new("V-OVR"),
        part_id: PartId::new("P-OVR"),
        vendor_part_number: None,
        currency: Currency::USD,
        unit: Unit::Ea,
        moq: Decimal::ONE,
        pack_size: Decimal::new(1, 4), // 0.0001
        lead_days: 5,
        preferred_rank: 1,
        country: "US".into(),
        tax_id: None,
        price_breaks: vec![PriceBreak {
            min_qty: Decimal::ONE,
            unit_price: d("1.00"),
        }],
        valid_from: None,
        valid_to: None,
        active: true,
    };
    // Decimal::MAX / 0.0001 overflows Decimal -> must return Err(Validation), not panic!
    assert!(matches!(
        pir_small_pack.order_qty_for(Decimal::MAX),
        Err(bomcad_erp_core::ErpError::Validation(_))
    ));

    let pir_max_price = PurchasingInfoRecord {
        id: "PIR-OVR-PRICE".into(),
        pack_size: Decimal::ONE,
        price_breaks: vec![PriceBreak {
            min_qty: Decimal::ONE,
            unit_price: Decimal::MAX,
        }],
        ..pir_small_pack
    };
    assert!(matches!(
        rank_sources_for(
            &[vendor],
            &[pir_max_price],
            &PartId::new("P-OVR"),
            d("2"),
            None,
            None,
            sample_date(),
        ),
        Err(bomcad_erp_core::ErpError::Validation(_))
    ));
}

// ============================================================================
// Wave 8 Pass 4 Permanent Regression Tests
// ============================================================================

#[test]
fn rt1_p4_p0_05_and_rt5_p4_p0_04_rfq_compare_convert_and_match3_checked_arithmetic_and_dates() {
    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = actor_with_role("buyer", Role::Buyer);
    let wh = actor_with_role("wh", Role::WarehouseOperator);
    let today = sample_date();

    // 1) Rfq::compare_quotes with quantity=Decimal::MAX, unit_price=2 -> Err(Validation), no panic.
    let mut rfq_mul = Rfq::create(
        "RFQ-OVR-MUL",
        company.clone(),
        plant.clone(),
        None,
        vec![RfqLine {
            line_no: 1,
            part_id: PartId::new("P-OVR"),
            description: "Overflow part".into(),
            quantity: Decimal::MAX,
            unit: Unit::Ea,
            wbs_id: None,
            weight_kg_per_unit: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    rfq_mul
        .add_quote(VendorQuote {
            quote_id: "Q-MUL".into(),
            vendor_id: VendorId::new("V-1"),
            currency: Currency::USD,
            valid_until: today,
            quoted_at: Utc::now(),
            lines: vec![VendorQuoteLine {
                rfq_line_no: 1,
                unit_price: Decimal::from(2),
                lead_days: 5,
                pack_size: Decimal::ONE,
                moq: Decimal::ONE,
                notes: None,
            }],
        })
        .unwrap();
    let mul_res = std::panic::catch_unwind(|| rfq_mul.compare_quotes(Currency::USD, None, today))
        .expect("compare_quotes must not panic on qty * unit_price overflow");
    assert!(matches!(mul_res, Err(ErpError::Validation(_))));

    // 2) Rfq::compare_quotes & convert_rfq_to_po with tiny pack_size (0.01) + Decimal::MAX qty -> Err(Validation).
    let mut rfq_pack = Rfq::create(
        "RFQ-OVR-PACK",
        company.clone(),
        plant.clone(),
        None,
        vec![RfqLine {
            line_no: 1,
            part_id: PartId::new("P-OVR"),
            description: "Small pack overflow".into(),
            quantity: Decimal::MAX,
            unit: Unit::Ea,
            wbs_id: None,
            weight_kg_per_unit: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    rfq_pack
        .add_quote(VendorQuote {
            quote_id: "Q-PACK".into(),
            vendor_id: VendorId::new("V-1"),
            currency: Currency::USD,
            valid_until: today,
            quoted_at: Utc::now(),
            lines: vec![VendorQuoteLine {
                rfq_line_no: 1,
                unit_price: d("0.01"),
                lead_days: 5,
                pack_size: d("0.01"),
                moq: Decimal::ONE,
                notes: None,
            }],
        })
        .unwrap();
    let pack_cmp = std::panic::catch_unwind(|| rfq_pack.compare_quotes(Currency::USD, None, today))
        .expect("compare_quotes must not panic on qty / pack_size overflow");
    assert!(matches!(pack_cmp, Err(ErpError::Validation(_))));
    let pack_conv = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        convert_rfq_to_po(
            &mut rfq_pack,
            "Q-PACK",
            "PO-PACK-FAIL",
            Currency::USD,
            Decimal::ONE,
            today,
            &buyer,
            &store,
            "w1",
        )
    }))
    .expect("convert_rfq_to_po must not panic on qty / pack_size overflow");
    assert!(matches!(pack_conv, Err(ErpError::Validation(_))));

    // 3) Two quotes at unit_price = 0.01 and unit_price = Decimal::MAX + lead_days = u32::MAX.
    let mut rfq_lead = Rfq::create(
        "RFQ-LEAD-MAX",
        company.clone(),
        plant.clone(),
        None,
        vec![RfqLine {
            line_no: 1,
            part_id: PartId::new("P-LEAD"),
            description: "Lead overflow".into(),
            quantity: Decimal::ONE,
            unit: Unit::Ea,
            wbs_id: None,
            weight_kg_per_unit: None,
        }],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    rfq_lead
        .add_quote(VendorQuote {
            quote_id: "Q-CHEAP".into(),
            vendor_id: VendorId::new("V-1"),
            currency: Currency::USD,
            valid_until: today,
            quoted_at: Utc::now(),
            lines: vec![VendorQuoteLine {
                rfq_line_no: 1,
                unit_price: d("0.01"),
                lead_days: u32::MAX,
                pack_size: Decimal::ONE,
                moq: Decimal::ONE,
                notes: None,
            }],
        })
        .unwrap();
    rfq_lead
        .add_quote(VendorQuote {
            quote_id: "Q-MAX".into(),
            vendor_id: VendorId::new("V-2"),
            currency: Currency::USD,
            valid_until: today,
            quoted_at: Utc::now(),
            lines: vec![VendorQuoteLine {
                rfq_line_no: 1,
                unit_price: Decimal::MAX,
                lead_days: 5,
                pack_size: Decimal::ONE,
                moq: Decimal::ONE,
                notes: None,
            }],
        })
        .unwrap();
    let cmp_two = std::panic::catch_unwind(|| rfq_lead.compare_quotes(Currency::USD, None, today))
        .expect("compare_quotes with 0.01 and Decimal::MAX must not panic")
        .unwrap();
    assert_eq!(cmp_two.ranked_quotes[0].quote_id, "Q-CHEAP");

    let lead_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        convert_rfq_to_po(
            &mut rfq_lead,
            "Q-CHEAP",
            "PO-LEAD-FAIL",
            Currency::USD,
            Decimal::ONE,
            today,
            &buyer,
            &store,
            "w1",
        )
    }))
    .expect("convert_rfq_to_po must not panic on lead_days = u32::MAX");
    assert!(matches!(lead_res, Err(ErpError::Validation(_))));

    // 4) three_way_match checked arithmetic on hostile VendorInvoiceLine inputs.
    let mut po = PurchaseOrder::draft(
        "PO-M3-OVR",
        company.clone(),
        plant,
        VendorId::new("V-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("P-M3"),
            description: "Penny part".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("0.01"),
            weight_kg_per_unit: None,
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
            gr_id: "GR-M3-1".into(),
            receipt_date: today,
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("5"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &wh,
        &store,
        "w1",
    )
    .unwrap();

    let tol = MatchTolerance::new(d("0"), d("0.05"), d("10.00")).unwrap();
    // 4a) invoiced_qty * invoiced_unit_price overflow
    let inv_mul = VendorInvoice {
        invoice_id: "INV-OVR-MUL".into(),
        company: company.clone(),
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-M3"),
            invoiced_qty: Decimal::MAX,
            invoiced_unit_price: Decimal::from(2),
            invoiced_amount: None,
        }],
    };
    let m3_mul = std::panic::catch_unwind(|| three_way_match(&po, &inv_mul, &tol, "acct"))
        .expect("three_way_match must not panic on invoiced_qty * invoiced_unit_price overflow");
    assert!(matches!(m3_mul, Err(ErpError::Validation(_))));

    // 4b) (invoiced_unit_price - po.unit_price) / po.unit_price overflow (Decimal::MAX / 0.01)
    let inv_pct = VendorInvoice {
        invoice_id: "INV-OVR-PCT".into(),
        company,
        vendor_id: VendorId::new("V-1"),
        po_id: po.id.clone(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-M3"),
            invoiced_qty: Decimal::ONE,
            invoiced_unit_price: Decimal::MAX,
            invoiced_amount: None,
        }],
    };
    let m3_pct = std::panic::catch_unwind(|| three_way_match(&po, &inv_pct, &tol, "acct"))
        .expect("three_way_match must not panic on price_diff / po.unit_price overflow");
    assert!(matches!(m3_pct, Err(ErpError::Validation(_))));
}

#[test]
fn rt1_p5_p0_02_and_rt5_p5_p0_03_po_draft_total_and_receive_goods_overflow_and_atomicity() {
    use bomcad_erp_core::EventFilter;

    let store = InMemoryEventStore::new();
    let company = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let buyer = actor_with_role("buyer-p5", Role::Buyer);
    let wh = actor_with_role("wh-p5", Role::WarehouseOperator);
    let today = sample_date();

    let mk_line = |line_no: u32, qty: Decimal, price: Decimal| PoLine {
        line_no,
        part_id: PartId::new(format!("P-{line_no}")),
        description: format!("Line {line_no}"),
        ordered_qty: qty,
        received_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        unit_price: price,
        weight_kg_per_unit: None,
        wbs_id: None,
        expected_delivery: None,
    };

    // 1) PurchaseOrder::draft rejects line multiplication overflow, total sum overflow, and FX overflow.
    let draft_mul = std::panic::catch_unwind(|| {
        PurchaseOrder::draft(
            "PO-OVR-MUL",
            company.clone(),
            plant.clone(),
            VendorId::new("V-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![mk_line(1, Decimal::MAX, Decimal::from(2))],
            &buyer,
            &store,
            "w1",
        )
    })
    .expect("PurchaseOrder::draft must not panic on ordered_qty * unit_price overflow");
    assert!(matches!(draft_mul, Err(ErpError::Validation(_))));

    let half_plus = d("50000000000000000000000000000"); // 5e28; 2 * 5e28 > Decimal::MAX (7.92e28)
    let draft_sum = std::panic::catch_unwind(|| {
        PurchaseOrder::draft(
            "PO-OVR-SUM",
            company.clone(),
            plant.clone(),
            VendorId::new("V-1"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![
                mk_line(1, Decimal::ONE, half_plus),
                mk_line(2, Decimal::ONE, half_plus),
            ],
            &buyer,
            &store,
            "w1",
        )
    })
    .expect("PurchaseOrder::draft must not panic on total_ordered sum overflow");
    assert!(matches!(draft_sum, Err(ErpError::Validation(_))));

    let draft_fx = std::panic::catch_unwind(|| {
        PurchaseOrder::draft(
            "PO-OVR-FX",
            company.clone(),
            plant.clone(),
            VendorId::new("V-1"),
            Currency::EUR,
            Currency::USD,
            Decimal::from(2),
            None,
            vec![mk_line(1, Decimal::ONE, half_plus)],
            &buyer,
            &store,
            "w1",
        )
    })
    .expect("PurchaseOrder::draft must not panic on functional FX conversion overflow");
    assert!(matches!(draft_fx, Err(ErpError::Validation(_))));
    assert!(store.query(&EventFilter::default()).unwrap().is_empty());

    // 2) PurchaseOrder::total_ordered / total_received and PoLine::checked_extended_* return Validation
    // on manually constructed overflowing PO lines, and extended_ordered never panics.
    let hostile_po = PurchaseOrder {
        id: "PO-HOSTILE-STRUCT".into(),
        company: company.clone(),
        plant: plant.clone(),
        vendor_id: VendorId::new("V-1"),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        status: PoStatus::Approved,
        rfq_id: None,
        created_by: buyer.id.clone(),
        approved_by: Some(buyer.id.clone()),
        created_at: Utc::now(),
        approved_at: Some(Utc::now()),
        lines: vec![PoLine {
            line_no: 1,
            part_id: PartId::new("P-OVR"),
            description: "Hostile".into(),
            ordered_qty: Decimal::MAX,
            received_qty: Decimal::MAX,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: Decimal::from(2),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        receipts: Vec::new(),
        cancel_reason: None,
    };
    assert!(matches!(
        std::panic::catch_unwind(|| hostile_po.total_ordered())
            .expect("total_ordered must not panic"),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        std::panic::catch_unwind(|| hostile_po.total_received())
            .expect("total_received must not panic"),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        hostile_po.lines[0].checked_extended_ordered(Currency::USD),
        Err(ErpError::Validation(_))
    ));
    assert!(matches!(
        hostile_po.lines[0].checked_extended_received(Currency::USD),
        Err(ErpError::Validation(_))
    ));
    let _ = std::panic::catch_unwind(|| hostile_po.lines[0].extended_ordered(Currency::USD))
        .expect("extended_ordered must not panic when rendering PO docs");

    // 3) receive_goods cumulative quantity overflow on repeated po_line_no inputs.
    let mut po_qty = PurchaseOrder::draft(
        "PO-GR-QTY-OVR",
        company.clone(),
        plant.clone(),
        VendorId::new("V-1"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line(1, d("10"), d("5"))],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po_qty.approve(&buyer, &store, "w1").unwrap();
    let gr_qty_ovr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        po_qty.receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-QTY-OVR".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![
                    GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: Decimal::MAX,
                        lot_id: None,
                        storage_location: None,
                    },
                    GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: Decimal::MAX,
                        lot_id: None,
                        storage_location: None,
                    },
                ],
            },
            &wh,
            &store,
            "w1",
        )
    }))
    .expect("receive_goods must not panic on cumulative line quantity overflow");
    assert!(matches!(gr_qty_ovr, Err(ErpError::Validation(_))));
    assert_eq!(po_qty.status, PoStatus::Approved);
    assert!(po_qty.receipts.is_empty());

    // 4) receive_goods single-line try_with_functional overflow (override FX rate).
    let mut po_fx = PurchaseOrder::draft(
        "PO-GR-FX-OVR",
        company.clone(),
        plant.clone(),
        VendorId::new("V-1"),
        Currency::EUR,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line(1, Decimal::ONE, half_plus)],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po_fx.approve(&buyer, &store, "w1").unwrap();
    let gr_fx_ovr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        po_fx.receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-FX-OVR".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: Some(Decimal::from(2)),
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: Decimal::ONE,
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &wh,
            &store,
            "w1",
        )
    }))
    .expect("receive_goods must not panic on try_with_functional overflow");
    assert!(matches!(gr_fx_ovr, Err(ErpError::Validation(_))));
    assert_eq!(po_fx.status, PoStatus::Approved);
    assert!(po_fx.receipts.is_empty());

    // 5) RT1-P5-P0-02 atomicity: each individual line fits in EUR and in USD at override FX=2
    // (2.5e28 * 2 = 5e28 < Decimal::MAX), but summing both lines in JournalEntry::validate_balanced()
    // overflows functional debits (10e28 > Decimal::MAX). MUST fail BEFORE store.append so zero
    // orphaned `po.received` events corrupt the store!
    let quarter_plus = d("25000000000000000000000000000"); // 2.5e28
    let mut po_atomic = PurchaseOrder::draft(
        "PO-GR-ATOMIC",
        company.clone(),
        plant,
        VendorId::new("V-1"),
        Currency::EUR,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![
            mk_line(1, Decimal::ONE, quarter_plus),
            mk_line(2, Decimal::ONE, quarter_plus),
        ],
        &buyer,
        &store,
        "w1",
    )
    .unwrap();
    po_atomic.approve(&buyer, &store, "w1").unwrap();

    let gr_atomic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        po_atomic.receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-ATOMIC-FAIL".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: Some(Decimal::from(2)),
                lines: vec![
                    GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: Decimal::ONE,
                        lot_id: None,
                        storage_location: None,
                    },
                    GoodsReceiptLineInput {
                        po_line_no: 2,
                        quantity_received: Decimal::ONE,
                        lot_id: None,
                        storage_location: None,
                    },
                ],
            },
            &wh,
            &store,
            "w1",
        )
    }))
    .expect("receive_goods must not panic when journal functional total overflows");
    assert!(matches!(gr_atomic, Err(ErpError::Validation(_))));
    assert_eq!(po_atomic.status, PoStatus::Approved);
    assert!(po_atomic.receipts.is_empty());
    assert_eq!(po_atomic.lines[0].received_qty, Decimal::ZERO);
    assert_eq!(po_atomic.lines[1].received_qty, Decimal::ZERO);

    // EventStore must contain zero `po.received` events for PO-GR-ATOMIC and replay cleanly!
    let received_events = store
        .query(&EventFilter {
            company: Some(company),
            aggregate_type: Some("po".into()),
            aggregate_id: Some("PO-GR-ATOMIC".into()),
            event_type: Some("po.received".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        received_events.is_empty(),
        "failed receive_goods must never persist orphaned po.received events"
    );
    let replayed = PurchaseOrder::replay_from_store(&store, "PO-GR-ATOMIC").unwrap();
    assert_eq!(replayed.status, PoStatus::Approved);
    assert!(replayed.receipts.is_empty());
}

#[test]
fn rt5_p6_p1_01_historical_gr_ir_clear_no_overflow_and_po_id_and_sticky_close() {
    let store = InMemoryEventStore::new();
    let co = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let actor = Actor {
        id: "admin".into(),
        display_name: "Admin".into(),
        roles: vec![Role::Buyer, Role::WarehouseOperator, Role::Accountant],
        allowed_companies: vec![co.clone()],
        allowed_plants: vec![plant.clone()],
    };

    // 1) Valid 1e15 qty * $1.00 PO + GR + 50% partial invoice (5e14) must NOT panic in cum_round!
    let mut po = PurchaseOrder::draft(
        "PO-LARGE-1E15",
        co.clone(),
        plant.clone(),
        VendorId::new("V-BIG"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("BULK-PART"),
            description: "Bulk fasteners".into(),
            ordered_qty: d("1000000000000000"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("1.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &actor,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&actor, &store, "w1").unwrap();
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-LARGE-1".into(),
            receipt_date: sample_date(),
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("1000000000000000"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &actor,
        &store,
        "w1",
    )
    .unwrap();

    let inv_half = VendorInvoice {
        invoice_id: "INV-HALF-1".into(),
        company: co.clone(),
        vendor_id: VendorId::new("V-BIG"),
        po_id: "PO-LARGE-1E15".into(),
        invoice_date: sample_date(),
        posting_date: sample_date(),
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("BULK-PART"),
            invoiced_qty: d("500000000000000"),
            invoiced_unit_price: d("1.00"),
            invoiced_amount: None,
        }],
    };
    let match_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        three_way_match(&po, &inv_half, &MatchTolerance::strict(), "acct")
    }))
    .expect("three_way_match must not panic on 1e15 * 5e14 intermediate product")
    .unwrap();
    match match_res {
        ThreeWayMatchResult::Matched { lines, journal_entry } => {
            assert_eq!(lines[0].gr_ir_clearing_amount.amount, d("500000000000000.00"));
            assert_eq!(lines[0].invoice_amount.amount, d("500000000000000.00"));
            assert!(journal_entry.validate_balanced().is_ok());
        }
        other => panic!("expected Matched for exact 50% partial invoice, got {other:?}"),
    }

    // 2) Mismatched invoice.po_id vs po.id must be rejected by three_way_match!
    let mut wrong_po_inv = inv_half.clone();
    wrong_po_inv.invoice_id = "INV-WRONG-PO".into();
    wrong_po_inv.po_id = "PO-DIFFERENT".into();
    let err_po = three_way_match(&po, &wrong_po_inv, &MatchTolerance::strict(), "acct")
        .expect_err("three_way_match must reject invoice.po_id != po.id");
    assert!(matches!(err_po, bomcad_erp_core::ErpError::Validation(_)));

    // 3) Sticky PeriodStatus::Closed in procure: raw period.opened after period.closed cannot reopen it.
    store
        .append(&[
            bomcad_erp_core::EventEnvelope::new(
                co.clone(),
                None,
                "admin",
                "test",
                "period",
                "2026-06",
                "period.closed",
                serde_json::json!({}),
            ),
            bomcad_erp_core::EventEnvelope::new(
                co,
                None,
                "rogue",
                "test",
                "period",
                "2026-06",
                "period.opened",
                serde_json::json!({}),
            ),
        ])
        .unwrap();
    let err_closed = match_and_post_vendor_invoice(
        &mut po,
        &inv_half,
        &MatchTolerance::strict(),
        &actor,
        &store,
        "w1",
    )
    .expect_err("hard-closed period must stay closed even if raw period.opened follows");
    assert!(matches!(err_closed, bomcad_erp_core::ErpError::ClosedPeriod { .. }));
}

#[test]
fn rt1_p8_p1_01_duplicate_po_id_rejected_and_gr_ir_meta_isolated_by_plant() {
    let store = InMemoryEventStore::new();
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let plant1 = PlantId::new("US-01");
    let plant2 = PlantId::new("US-02");
    let de_plant = PlantId::new("DE-01");
    let admin = Actor::system_admin("admin-p8");
    let today = sample_date();

    let mk_line = |qty: Decimal, price: Decimal| PoLine {
        line_no: 1,
        part_id: PartId::new("P-DUP-01"),
        description: "CNC Spindle".into(),
        ordered_qty: qty,
        received_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        unit_price: price,
        weight_kg_per_unit: None,
        wbs_id: None,
        expected_delivery: None,
    };

    // 1. Draft, approve, receive 10 ea @ $100, and match INV-1 for PO-001 in US01/US-01.
    let mut po1 = PurchaseOrder::draft(
        "PO-001",
        us01.clone(),
        plant1.clone(),
        VendorId::new("V-ACME"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line(d("10"), d("100.00"))],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po1.approve(&admin, &store, "w1").unwrap();
    po1.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-1".into(),
            receipt_date: today,
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![GoodsReceiptLineInput {
                po_line_no: 1,
                quantity_received: d("10"),
                lot_id: None,
                storage_location: None,
            }],
        },
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    let inv1 = VendorInvoice {
        invoice_id: "INV-1".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-ACME"),
        po_id: "PO-001".into(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-DUP-01"),
            invoiced_qty: d("10"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let res1 = match_and_post_vendor_invoice(
        &mut po1,
        &inv1,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert!(matches!(res1, ThreeWayMatchResult::Matched { .. }));

    // 2. Duplicate PO id in the same company (same plant OR another plant) MUST be rejected!
    let dup_same_plant = PurchaseOrder::draft(
        "PO-001",
        us01.clone(),
        plant1.clone(),
        VendorId::new("V-ACME"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line(d("5"), d("100.00"))],
        &admin,
        &store,
        "w1",
    );
    assert!(
        matches!(&dup_same_plant, Err(ErpError::Validation(msg)) if msg.contains("duplicate PO id 'PO-001'")),
        "duplicate PO-001 in same plant must fail: {dup_same_plant:?}"
    );

    let dup_other_plant = PurchaseOrder::draft(
        "PO-001",
        us01.clone(),
        plant2.clone(),
        VendorId::new("V-ACME"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line(d("5"), d("100.00"))],
        &admin,
        &store,
        "w1",
    );
    assert!(
        matches!(&dup_other_plant, Err(ErpError::Validation(msg)) if msg.contains("duplicate PO id 'PO-001'")),
        "duplicate PO-001 in another plant of same company must fail: {dup_other_plant:?}"
    );

    // 3. Reusing the same PO id in a DIFFERENT company (DE01) MUST still succeed cleanly!
    let po_de = PurchaseOrder::draft(
        "PO-001",
        de01.clone(),
        de_plant,
        VendorId::new("V-DE"),
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        None,
        vec![mk_line(d("5"), d("100.00"))],
        &admin,
        &store,
        "w1",
    )
    .expect("same PO id in a separate company must be permitted");
    assert_eq!(po_de.company, de01);

    // 4. Original PO replay remains completely intact (received_qty=10, invoiced_qty=10, Invoiced).
    let replayed = PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-001").unwrap();
    assert_eq!(replayed.lines[0].received_qty, d("10"));
    assert_eq!(replayed.lines[0].invoiced_qty, d("10"));
    assert_eq!(replayed.status, PoStatus::Invoiced);

    // 5. Cross-plant GR/IR isolation: even if raw store contains po.invoice_matched events for
    //    another plant (US-02) with the same PO id, US-01's GR/IR clearing must ignore them.
    let store_cross = InMemoryEventStore::new();
    let mut po_p1 = PurchaseOrder::draft(
        "PO-PLANT-ISO",
        us01.clone(),
        plant1.clone(),
        VendorId::new("V-ACME"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line(d("5"), d("100.00"))],
        &admin,
        &store_cross,
        "w1",
    )
    .unwrap();
    po_p1.approve(&admin, &store_cross, "w1").unwrap();
    po_p1
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-P1".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("5"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store_cross,
            "w1",
        )
        .unwrap();

    // Inject a rogue/legacy po.invoice_matched event on plant US-02 for the same PO id.
    store_cross
        .append(&[bomcad_erp_core::EventEnvelope::new(
            us01.clone(),
            Some(plant2),
            "admin-p8",
            "legacy",
            "po",
            "PO-PLANT-ISO",
            "po.invoice_matched",
            serde_json::json!({
                "invoice_id": "INV-OTHER-PLANT",
                "line_invoiced_qtys": { "1": "10" },
                "line_cleared_gr_qtys": { "1": "10" },
                "new_status": "invoiced"
            }),
        )])
        .unwrap();

    let inv_p1 = VendorInvoice {
        invoice_id: "INV-P1".into(),
        company: us01,
        vendor_id: VendorId::new("V-ACME"),
        po_id: "PO-PLANT-ISO".into(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("P-DUP-01"),
            invoiced_qty: d("5"),
            invoiced_unit_price: d("100.00"),
            invoiced_amount: None,
        }],
    };
    let match_p1 = match_and_post_vendor_invoice(
        &mut po_p1,
        &inv_p1,
        &MatchTolerance::strict(),
        &admin,
        &store_cross,
        "w1",
    )
    .unwrap();
    match match_p1 {
        ThreeWayMatchResult::Matched { lines, journal_entry } => {
            assert_eq!(lines[0].gr_ir_clearing_amount.amount, d("500.00"));
            assert_eq!(lines[0].price_variance.amount, Decimal::ZERO);
            assert!(journal_entry.validate_balanced().is_ok());
            // Verify DR 2110 GR/IR Clearing is full $500.00 (not poisoned to $0 / $500 PPV).
            let dr_2110: Decimal = journal_entry
                .lines
                .iter()
                .filter(|l| l.account.as_str() == "2110")
                .map(|l| l.debit)
                .sum();
            let dr_5100: Decimal = journal_entry
                .lines
                .iter()
                .filter(|l| l.account.as_str() == "5100")
                .map(|l| l.debit)
                .sum();
            assert_eq!(dr_2110, d("500.00"));
            assert_eq!(dr_5100, Decimal::ZERO);
        }
        other => panic!("expected Matched with full $500 GR/IR clearing, got {other:?}"),
    }
}

#[test]
fn rt3_p9_p0_01_sourcing_catalog_rebuild_ignores_malformed_and_cross_tenant_overwrites() {
    use bomcad_erp_core::{EventEnvelope, EventStore};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("proc-admin");
    let us01 = CompanyCode::new("US01");
    let p1 = PlantId::new("US-01");
    let p2 = PlantId::new("US-02");

    let mut cat = SourcingCatalog::new();
    let v_legit = Vendor {
        id: VendorId::new("V-SHARED"),
        name: "Legit Supplier".into(),
        country: "US".into(),
        tax_id: Some("US-123".into()),
        default_currency: Currency::USD,
        payment_terms: "NET30".into(),
        preferred_rank: 1,
        active: true,
        email: None,
        notes: None,
    };
    cat.upsert_vendor(v_legit, &us01, Some(p1.clone()), &admin, &store, "w1")
        .unwrap();

    // Inject forged plant US-02 overwrite and malformed payload.
    let v_forged = Vendor {
        id: VendorId::new("V-SHARED"),
        name: "Hijacked Supplier".into(),
        country: "US".into(),
        tax_id: Some("US-999".into()),
        default_currency: Currency::USD,
        payment_terms: "NET999".into(),
        preferred_rank: 99,
        active: false,
        email: None,
        notes: None,
    };
    store
        .append(&[
            EventEnvelope::new(
                us01.clone(),
                Some(p2),
                "rogue",
                "rogue",
                "vendor",
                "V-SHARED",
                "vendor.upserted",
                serde_json::to_value(&v_forged).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(p1),
                "rogue",
                "rogue",
                "vendor",
                "V-BROKEN",
                "vendor.upserted",
                serde_json::json!({ "garbage": true }),
            ),
        ])
        .unwrap();

    let rebuilt = SourcingCatalog::rebuild_from_store(&store, Some(&us01)).unwrap();
    assert_eq!(rebuilt.vendors.len(), 1);
    assert_eq!(rebuilt.vendors[&VendorId::new("V-SHARED")].name, "Legit Supplier");
}

#[test]
fn rt5_p2_p1_01_apply_prepared_receipt_rejects_duplicate_wrong_po_and_stale_baseline() {
    use bomcad_erp_core::EventStore;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("proc-rt5-p2");
    let us01 = CompanyCode::new("US01");
    let de01 = CompanyCode::new("DE01");
    let p1 = PlantId::new("US-01");
    let p2 = PlantId::new("US-02");
    let de_p1 = PlantId::new("DE-01");
    let today = sample_date();

    let mk_line = |qty: &str| PoLine {
        line_no: 1,
        part_id: PartId::new("PART-PREP-01"),
        description: "Precision Bearing".into(),
        ordered_qty: d(qty),
        received_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        unit_price: d("100.00"),
        weight_kg_per_unit: None,
        wbs_id: None,
        expected_delivery: None,
    };

    let mut po_main = PurchaseOrder::draft(
        "PO-PREP-MAIN",
        us01.clone(),
        p1.clone(),
        VendorId::new("V-PREP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_main.approve(&admin, &store, "w1").unwrap();

    // 1. Double-apply of the same PreparedGoodsReceipt MUST fail closed without duplicating receipts.
    let prepared_gr1 = po_main
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-PREP-01".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("4"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    store
        .append(std::slice::from_ref(prepared_gr1.event()))
        .unwrap();
    po_main.apply_prepared_receipt(&prepared_gr1).unwrap();
    assert_eq!(po_main.receipts.len(), 1);
    assert_eq!(po_main.lines[0].received_qty, d("4"));
    assert_eq!(po_main.status, PoStatus::PartiallyReceived);

    let dup_err = po_main.apply_prepared_receipt(&prepared_gr1).unwrap_err();
    assert!(
        matches!(dup_err, ErpError::Validation(_)),
        "expected Validation on double-apply, got {dup_err:?}"
    );
    assert_eq!(po_main.receipts.len(), 1);
    assert_eq!(po_main.lines[0].received_qty, d("4"));

    // Mutating receipt.gr_id on a cloned PreparedGoodsReceipt must ALSO fail closed.
    let mut tampered = prepared_gr1.clone();
    tampered.receipt.gr_id = "GR-TAMPERED".into();
    let tamper_err = po_main.apply_prepared_receipt(&tampered).unwrap_err();
    assert!(matches!(tamper_err, ErpError::Validation(_)));
    assert_eq!(po_main.receipts.len(), 1);

    // 2. Applying a PreparedGoodsReceipt to a different PO (different id, plant, or company) fails closed.
    let mut po_other_id = PurchaseOrder::draft(
        "PO-PREP-OTHER",
        us01.clone(),
        p1.clone(),
        VendorId::new("V-PREP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_other_id.approve(&admin, &store, "w1").unwrap();
    assert!(matches!(
        po_other_id.apply_prepared_receipt(&prepared_gr1),
        Err(ErpError::Validation(_))
    ));
    assert!(po_other_id.receipts.is_empty());
    assert_eq!(po_other_id.lines[0].received_qty, Decimal::ZERO);
    assert_eq!(po_other_id.status, PoStatus::Approved);

    // Different plant with same PO id (simulated separate store).
    let store_p2 = InMemoryEventStore::new();
    let mut po_other_plant = PurchaseOrder::draft(
        "PO-PREP-MAIN",
        us01.clone(),
        p2,
        VendorId::new("V-PREP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store_p2,
        "w1",
    )
    .unwrap();
    po_other_plant.approve(&admin, &store_p2, "w1").unwrap();
    assert!(matches!(
        po_other_plant.apply_prepared_receipt(&prepared_gr1),
        Err(ErpError::Validation(_))
    ));
    assert!(po_other_plant.receipts.is_empty());

    // Different company with same PO id.
    let mut po_other_co = PurchaseOrder::draft(
        "PO-PREP-MAIN",
        de01,
        de_p1,
        VendorId::new("V-PREP"),
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_other_co.approve(&admin, &store, "w1").unwrap();
    assert!(matches!(
        po_other_co.apply_prepared_receipt(&prepared_gr1),
        Err(ErpError::Validation(_))
    ));
    assert!(po_other_co.receipts.is_empty());

    // 3. Applying a stale PreparedGoodsReceipt after an intervening receipt MUST fail closed
    //    without erasing the intervening received_qty!
    let mut po_stale = PurchaseOrder::draft(
        "PO-PREP-STALE",
        us01,
        p1,
        VendorId::new("V-PREP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_stale.approve(&admin, &store, "w1").unwrap();

    // Prepare GR-STALE-B while received_qty == 0 (next received_qty would be 3).
    let stale_prepared = po_stale
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-STALE-B".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("3"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    // Intervening receipt GR-STALE-A receives 5 units (received_qty becomes 5).
    po_stale
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-STALE-A".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("5"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w1",
        )
        .unwrap();
    assert_eq!(po_stale.lines[0].received_qty, d("5"));
    assert_eq!(po_stale.receipts.len(), 1);

    // Applying stale_prepared must fail closed and leave received_qty == 5 intact!
    let stale_err = po_stale.apply_prepared_receipt(&stale_prepared).unwrap_err();
    assert!(
        matches!(stale_err, ErpError::Validation(_)),
        "expected Validation for stale PreparedGoodsReceipt, got {stale_err:?}"
    );
    assert_eq!(po_stale.lines[0].received_qty, d("5"));
    assert_eq!(po_stale.receipts.len(), 1);
    assert_eq!(po_stale.receipts[0].gr_id, "GR-STALE-A");
}

#[test]
fn rt1_p0_01_and_rt5_p0_03_same_day_and_backdated_po_received_replay_and_monotonic_status() {
    use bomcad_erp_core::{EventEnvelope, JsonlSqliteStore};
    use chrono::TimeZone;

    let dir = tempfile::TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(dir.path()).unwrap();
    let admin = Actor::system_admin("proc-rt1-p0-01");
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let today = Utc::now().date_naive();
    let yesterday = today - chrono::Duration::days(1);

    let mk_line = |qty: &str| PoLine {
        line_no: 1,
        part_id: PartId::new("PART-REPLAY-01"),
        description: "Servo Actuator".into(),
        ordered_qty: d(qty),
        received_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        unit_price: d("125.00"),
        weight_kg_per_unit: None,
        wbs_id: None,
        expected_delivery: None,
    };

    // 1. Draft + approve PO at current wall-clock UTC time (e.g. today 21:30Z).
    let mut po = PurchaseOrder::draft(
        "PO-SQLITE-REPLAY",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-NORDKAPP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&admin, &store, "w1").unwrap();

    // 2. Receive GR-1 (4 of 10) with `occurred_at` set to today 00:00:00.000002Z (strictly BEFORE
    //    `po.drafted.occurred_at` — reproducing MIGO same-day posting_date ordering in query_sqlite).
    let prep_gr1 = po
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-SAMEDAY-1".into(),
                receipt_date: today,
                delivery_note: Some("DN-1".into()),
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("4"),
                    lot_id: None,
                    storage_location: Some("MAIN".into()),
                }],
            },
            &admin,
            &store,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let mut ev_gr1 = prep_gr1.event.clone();
    ev_gr1.occurred_at = today
        .and_hms_micro_opt(0, 0, 0, 2)
        .unwrap()
        .and_utc();
    store.append(&[ev_gr1]).unwrap();
    po.apply_prepared_receipt(&prep_gr1).unwrap();

    // Replay from SQLite MUST NOT drop `po.received` even though `occurred_at < po.drafted.occurred_at`!
    let replayed_1 =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-SQLITE-REPLAY").unwrap();
    assert_eq!(replayed_1.status, PoStatus::PartiallyReceived);
    assert_eq!(replayed_1.receipts.len(), 1);
    assert_eq!(replayed_1.receipts[0].gr_id, "GR-SAMEDAY-1");
    assert_eq!(replayed_1.lines[0].received_qty, d("4"));

    // 3. Receive GR-2 (6 of 10) with an even EARLIER backdated `occurred_at` (yesterday 00:00:00.000002Z).
    //    SQLite returns [GR-2 (Received), GR-1 (PartiallyReceived), Draft, Approved] by occurred_at ASC!
    let prep_gr2 = po
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-BACKDATED-2".into(),
                receipt_date: yesterday,
                delivery_note: Some("DN-2".into()),
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("6"),
                    lot_id: None,
                    storage_location: Some("MAIN".into()),
                }],
            },
            &admin,
            &store,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let mut ev_gr2 = prep_gr2.event.clone();
    ev_gr2.occurred_at = yesterday
        .and_hms_micro_opt(0, 0, 0, 2)
        .unwrap()
        .and_utc();
    store.append(&[ev_gr2]).unwrap();
    po.apply_prepared_receipt(&prep_gr2).unwrap();

    // Replay MUST derive Received monotonically (never reverting Received -> PartiallyReceived!).
    let mut replayed_2 =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-SQLITE-REPLAY").unwrap();
    assert_eq!(replayed_2.status, PoStatus::Received);
    assert_eq!(replayed_2.receipts.len(), 2);
    assert_eq!(replayed_2.lines[0].received_qty, d("10"));

    // 4. 3-Way match & close PO (also exercising `load_gr_ir_meta_from_store` causal sort on SQLite).
    let inv = VendorInvoice {
        invoice_id: "INV-SQLITE-1".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-NORDKAPP"),
        po_id: "PO-SQLITE-REPLAY".into(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("PART-REPLAY-01"),
            invoiced_qty: d("10"),
            invoiced_unit_price: d("125.00"),
            invoiced_amount: None,
        }],
    };
    let match_res = match_and_post_vendor_invoice(
        &mut replayed_2,
        &inv,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert!(matches!(match_res, ThreeWayMatchResult::Matched { .. }));
    assert_eq!(replayed_2.status, PoStatus::Invoiced);

    replayed_2.close(&admin, &store, "w1").unwrap();
    assert_eq!(replayed_2.status, PoStatus::Closed);

    // 5. Inject rogue raw events after Close (late `po.approved` + duplicate `po.received` with
    //    `GR-SAMEDAY-1`): replay MUST keep status `Closed`, receipts len 2, received_qty 10!
    let rogue_approved = EventEnvelope::new(
        us01.clone(),
        Some(plant.clone()),
        &admin.id,
        "w-rogue",
        "po",
        "PO-SQLITE-REPLAY",
        "po.approved",
        serde_json::json!({
            "approved_by": "rogue",
            "approved_at": Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        }),
    );
    let mut rogue_dup_gr = prep_gr1.event.clone();
    rogue_dup_gr.id = bomcad_erp_core::EventId::now();
    rogue_dup_gr.seq = None;
    rogue_dup_gr.recorded_at = Utc::now();
    store.append(&[rogue_approved, rogue_dup_gr]).unwrap();

    let replayed_closed =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-SQLITE-REPLAY").unwrap();
    assert_eq!(replayed_closed.status, PoStatus::Closed);
    assert_eq!(replayed_closed.receipts.len(), 2);
    assert_eq!(replayed_closed.lines[0].received_qty, d("10"));
    assert_eq!(replayed_closed.lines[0].invoiced_qty, d("10"));

    // 6. Verify replay transition guards for raw invalid events across Draft / Cancelled / PartiallyReceived:
    let mem = InMemoryEventStore::new();
    let po_draft = PurchaseOrder::draft(
        "PO-GUARD-DRAFT",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-NORDKAPP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &mem,
        "w1",
    )
    .unwrap();
    // Rogue `po.closed` on Draft + rogue `po.received` on Draft must be ignored.
    let rogue_close_draft = EventEnvelope::new(
        us01.clone(),
        Some(plant.clone()),
        &admin.id,
        "w-rogue",
        "po",
        &po_draft.id,
        "po.closed",
        serde_json::json!({ "closed_by": "rogue", "closed_at": Utc::now() }),
    );
    let mut rogue_gr_draft = prep_gr1.event.clone();
    rogue_gr_draft.id = bomcad_erp_core::EventId::now();
    rogue_gr_draft.seq = None;
    rogue_gr_draft.aggregate_id = po_draft.id.clone();
    rogue_gr_draft.payload["receipt"]["po_id"] = serde_json::json!(po_draft.id);
    rogue_gr_draft.payload["receipt"]["gr_id"] = serde_json::json!("GR-UNAPPROVED");
    mem.append(&[rogue_close_draft, rogue_gr_draft]).unwrap();
    let replayed_draft =
        PurchaseOrder::replay_from_store_for_company(&mem, &us01, "PO-GUARD-DRAFT").unwrap();
    assert_eq!(replayed_draft.status, PoStatus::Draft);
    assert!(replayed_draft.receipts.is_empty());

    // Cancelled PO ignores subsequent raw `po.received`.
    let mut po_cancel = PurchaseOrder::draft(
        "PO-GUARD-CANCEL",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-NORDKAPP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &mem,
        "w1",
    )
    .unwrap();
    po_cancel.approve(&admin, &mem, "w1").unwrap();
    let prep_before_cancel = po_cancel
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-AFTER-CANCEL-RAW".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("3"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &mem,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    po_cancel.cancel("cancelled", &admin, &mem, "w1").unwrap();
    let mut post_cancel_gr = prep_before_cancel.event.clone();
    post_cancel_gr.id = bomcad_erp_core::EventId::now();
    post_cancel_gr.seq = None;
    post_cancel_gr.recorded_at = Utc::now() + chrono::Duration::seconds(1);
    mem.append(&[post_cancel_gr]).unwrap();
    let replayed_cancel =
        PurchaseOrder::replay_from_store_for_company(&mem, &us01, "PO-GUARD-CANCEL").unwrap();
    assert_eq!(replayed_cancel.status, PoStatus::Cancelled);
    assert!(replayed_cancel.receipts.is_empty());
    assert_eq!(replayed_cancel.lines[0].received_qty, Decimal::ZERO);

    // PartiallyReceived PO ignores rogue `po.cancelled`, duplicate `gr_id`, non-positive qty,
    // unknown `po_line_no`, and over-receipt (`received_qty > ordered_qty`).
    let mut po_part = PurchaseOrder::draft(
        "PO-GUARD-PARTIAL",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-NORDKAPP"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &mem,
        "w1",
    )
    .unwrap();
    po_part.approve(&admin, &mem, "w1").unwrap();
    let valid_gr = po_part
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-VALID-6".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("6"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &mem,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    mem.append(std::slice::from_ref(&valid_gr.event)).unwrap();
    po_part.apply_prepared_receipt(&valid_gr).unwrap();

    let rogue_cancel_after_gr = EventEnvelope::new(
        us01.clone(),
        Some(plant.clone()),
        &admin.id,
        "w-rogue",
        "po",
        &po_part.id,
        "po.cancelled",
        serde_json::json!({ "cancelled_by": "rogue", "reason": "late cancel" }),
    );
    let mut rogue_dup = valid_gr.event.clone();
    rogue_dup.id = bomcad_erp_core::EventId::now();
    rogue_dup.seq = None;
    rogue_dup.recorded_at = Utc::now() + chrono::Duration::seconds(1);

    let mut rogue_zero_qty = valid_gr.event.clone();
    rogue_zero_qty.id = bomcad_erp_core::EventId::now();
    rogue_zero_qty.seq = None;
    rogue_zero_qty.recorded_at = Utc::now() + chrono::Duration::seconds(2);
    rogue_zero_qty.payload["receipt"]["gr_id"] = serde_json::json!("GR-ZERO-QTY");
    rogue_zero_qty.payload["receipt"]["lines"][0]["quantity_received"] = serde_json::json!("0");

    let mut rogue_bad_line = valid_gr.event.clone();
    rogue_bad_line.id = bomcad_erp_core::EventId::now();
    rogue_bad_line.seq = None;
    rogue_bad_line.recorded_at = Utc::now() + chrono::Duration::seconds(3);
    rogue_bad_line.payload["receipt"]["gr_id"] = serde_json::json!("GR-BAD-LINE");
    rogue_bad_line.payload["receipt"]["lines"][0]["po_line_no"] = serde_json::json!(99);

    let mut rogue_over = valid_gr.event.clone();
    rogue_over.id = bomcad_erp_core::EventId::now();
    rogue_over.seq = None;
    rogue_over.recorded_at = Utc::now() + chrono::Duration::seconds(4);
    rogue_over.payload["receipt"]["gr_id"] = serde_json::json!("GR-OVER-5");
    rogue_over.payload["receipt"]["lines"][0]["quantity_received"] = serde_json::json!("5");

    mem.append(&[
        rogue_cancel_after_gr,
        rogue_dup,
        rogue_zero_qty,
        rogue_bad_line,
        rogue_over,
    ])
    .unwrap();

    let replayed_part =
        PurchaseOrder::replay_from_store_for_company(&mem, &us01, "PO-GUARD-PARTIAL").unwrap();
    assert_eq!(replayed_part.status, PoStatus::PartiallyReceived);
    assert_eq!(replayed_part.receipts.len(), 1);
    assert_eq!(replayed_part.receipts[0].gr_id, "GR-VALID-6");
    assert_eq!(replayed_part.lines[0].received_qty, d("6"));
}

#[test]
fn rt5_p0_03_stale_handle_prepare_and_receive_goods_fail_closed_against_store() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("proc-rt5-p0-03");
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let today = sample_date();

    let mk_line = |qty: &str| PoLine {
        line_no: 1,
        part_id: PartId::new("PART-STALE-STORE"),
        description: "Hydraulic Valve".into(),
        ordered_qty: d(qty),
        received_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        unit_price: d("80.00"),
        weight_kg_per_unit: None,
        wbs_id: None,
        expected_delivery: None,
    };

    let mut po_live = PurchaseOrder::draft(
        "PO-STALE-GUARD",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-STALE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_live.approve(&admin, &store, "w1").unwrap();

    // Clone stale handles while PO is still Approved with received_qty == 0.
    let mut po_stale_dup = po_live.clone();
    let mut po_stale_over = po_live.clone();
    let mut po_stale_closed = po_live.clone();

    // Live handle receives 6 of 10 under GR-LIVE-1.
    po_live
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-LIVE-1".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("6"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w1",
        )
        .unwrap();

    // 1. Stale handle attempting duplicate `gr_id` MUST fail closed against store.
    let dup_err = po_stale_dup
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-LIVE-1".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("4"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w2",
        )
        .unwrap_err();
    assert!(
        matches!(dup_err, ErpError::Validation(_)),
        "expected Validation for duplicate gr_id on stale handle, got {dup_err:?}"
    );

    // 2. Stale handle attempting over-receipt (or any divergent received_qty baseline) MUST fail closed.
    let over_err = po_stale_over
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-STALE-OVER".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("6"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w2",
        )
        .unwrap_err();
    assert!(
        matches!(over_err, ErpError::Validation(_)),
        "expected Validation for stale-handle over-receipt, got {over_err:?}"
    );
    let small_stale_err = po_stale_over
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-STALE-SMALL".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("2"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w2",
            None,
            None,
            None,
            None,
        )
        .unwrap_err();
    assert!(
        matches!(small_stale_err, ErpError::Validation(_)),
        "expected Validation for stale-handle received_qty divergence, got {small_stale_err:?}"
    );

    // 3. Complete receipt, invoice, and close via live handle -> stale handle MUST fail closed on Closed PO.
    po_live
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-LIVE-2".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("4"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w1",
        )
        .unwrap();
    let inv = VendorInvoice {
        invoice_id: "INV-STALE-CLOSE".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-STALE"),
        po_id: "PO-STALE-GUARD".into(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("PART-STALE-STORE"),
            invoiced_qty: d("10"),
            invoiced_unit_price: d("80.00"),
            invoiced_amount: None,
        }],
    };
    let mres = match_and_post_vendor_invoice(
        &mut po_live,
        &inv,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert!(matches!(mres, ThreeWayMatchResult::Matched { .. }));
    po_live.close(&admin, &store, "w1").unwrap();

    let closed_err = po_stale_closed
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-AFTER-CLOSE".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("1"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w2",
        )
        .unwrap_err();
    assert!(
        matches!(closed_err, ErpError::Validation(_)),
        "expected Validation for stale-handle receipt against Closed PO, got {closed_err:?}"
    );

    // 4. Separate PO cancelled via live handle -> stale handle MUST fail closed on Cancelled PO.
    let mut po_cancel_live = PurchaseOrder::draft(
        "PO-STALE-CANCEL",
        us01.clone(),
        plant,
        VendorId::new("V-STALE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![mk_line("10")],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_cancel_live.approve(&admin, &store, "w1").unwrap();
    let mut po_cancel_stale = po_cancel_live.clone();
    po_cancel_live
        .cancel("obsolete spec", &admin, &store, "w1")
        .unwrap();

    let cancel_err = po_cancel_stale
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-AFTER-CANCEL".into(),
                receipt_date: today,
                delivery_note: None,
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("1"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w2",
        )
        .unwrap_err();
    assert!(
        matches!(cancel_err, ErpError::Validation(_)),
        "expected Validation for stale-handle receipt against Cancelled PO, got {cancel_err:?}"
    );

    let replayed_closed =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-STALE-GUARD").unwrap();
    assert_eq!(replayed_closed.status, PoStatus::Closed);
    assert_eq!(replayed_closed.lines[0].received_qty, d("10"));
    assert_eq!(replayed_closed.receipts.len(), 2);

    let replayed_cancelled =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, "PO-STALE-CANCEL").unwrap();
    assert_eq!(replayed_cancelled.status, PoStatus::Cancelled);
    assert_eq!(replayed_cancelled.lines[0].received_qty, Decimal::ZERO);
    assert!(replayed_cancelled.receipts.is_empty());
}

#[test]
fn rt5_p1_01_apply_prepared_receipt_rejects_receipt_tampering_and_po_attribute_divergence() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("proc-rt5-p1-01");
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let today = sample_date();

    let mut po = PurchaseOrder::draft(
        "PO-TAMPER-01",
        us01,
        plant,
        VendorId::new("V-ORIG"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("PART-ORIG"),
            description: "Original Valve".into(),
            ordered_qty: d("10"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("100.00"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&admin, &store, "w1").unwrap();

    let prepared = po
        .prepare_receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-TAMPER-01".into(),
                receipt_date: today,
                delivery_note: Some("DN-ORIG".into()),
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("4"),
                    lot_id: None,
                    storage_location: None,
                }],
            },
            &admin,
            &store,
            "w1",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    // 1. Mutating ANY field on `prepared.receipt` (while keeping gr_id/po_id/company/plant intact)
    //    MUST fail closed because `prepared.receipt != prepared.validated_receipt`.
    let mut tamper_val = prepared.clone();
    tamper_val.receipt.lines[0].extended_value = Money::new(d("1.00"), Currency::USD);
    assert!(matches!(
        po.apply_prepared_receipt(&tamper_val),
        Err(ErpError::Validation(_))
    ));

    let mut tamper_qty = prepared.clone();
    tamper_qty.receipt.lines[0].quantity_received = d("99");
    assert!(matches!(
        po.apply_prepared_receipt(&tamper_qty),
        Err(ErpError::Validation(_))
    ));

    let mut tamper_note = prepared.clone();
    tamper_note.receipt.delivery_note = Some("DN-FORGED".into());
    assert!(matches!(
        po.apply_prepared_receipt(&tamper_note),
        Err(ErpError::Validation(_))
    ));

    let mut tamper_je = prepared.clone();
    tamper_je.receipt.journal_entry_id = "JE-FORGED".into();
    assert!(matches!(
        po.apply_prepared_receipt(&tamper_je),
        Err(ErpError::Validation(_))
    ));
    assert!(po.receipts.is_empty());
    assert_eq!(po.lines[0].received_qty, Decimal::ZERO);

    // 2. Diverged PO attributes (`vendor_id`, `currency`, `part_id`, `unit_price`, `unit`, `wbs_id`)
    //    MUST fail closed even when `id`/`company`/`plant` and line quantities match.
    let mut po_diff_vendor = po.clone();
    po_diff_vendor.vendor_id = VendorId::new("V-OTHER");
    assert!(matches!(
        po_diff_vendor.apply_prepared_receipt(&prepared),
        Err(ErpError::Validation(_))
    ));

    let mut po_diff_ccy = po.clone();
    po_diff_ccy.currency = Currency::EUR;
    assert!(matches!(
        po_diff_ccy.apply_prepared_receipt(&prepared),
        Err(ErpError::Validation(_))
    ));

    let mut po_diff_part = po.clone();
    po_diff_part.lines[0].part_id = PartId::new("PART-OTHER");
    assert!(matches!(
        po_diff_part.apply_prepared_receipt(&prepared),
        Err(ErpError::Validation(_))
    ));

    let mut po_diff_price = po.clone();
    po_diff_price.lines[0].unit_price = d("250.00");
    assert!(matches!(
        po_diff_price.apply_prepared_receipt(&prepared),
        Err(ErpError::Validation(_))
    ));

    let mut po_diff_unit = po.clone();
    po_diff_unit.lines[0].unit = Unit::Kg;
    assert!(matches!(
        po_diff_unit.apply_prepared_receipt(&prepared),
        Err(ErpError::Validation(_))
    ));

    let mut po_diff_wbs = po.clone();
    po_diff_wbs.lines[0].wbs_id = Some(WbsId::new("WBS-ETO-99"));
    assert!(matches!(
        po_diff_wbs.apply_prepared_receipt(&prepared),
        Err(ErpError::Validation(_))
    ));

    // 3. Unmodified valid `prepared` still applies cleanly to original `po`.
    store.append(std::slice::from_ref(prepared.event())).unwrap();
    po.apply_prepared_receipt(&prepared).unwrap();
    assert_eq!(po.status, PoStatus::PartiallyReceived);
    assert_eq!(po.receipts.len(), 1);
    assert_eq!(po.lines[0].received_qty, d("4"));
}

#[test]
fn six_decimal_bar_stock_po_gr_and_penny_rounding_ppv_sweep_zeroes_gr_ir() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("owen-bar-6dp");
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let today = sample_date();

    // Exact 6-dp unit price: $192.00 / 144 in = $1.333333/in (eliminating $0.48 2-dp drift!)
    let unit_price_6dp = PoLine::unit_price_from_total(d("192.00"), d("144")).unwrap();
    assert_eq!(unit_price_6dp, d("1.333333"));

    // 1) Full single bar receipt: 144 in @ $1.333333/in = $192.00 exact, GR/IR == 0.00!
    let mut po_full = PurchaseOrder::draft(
        "PO-BAR-144-FULL",
        us01.clone(),
        plant.clone(),
        VendorId::new("V-RYERSON"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("BAR-6061-2DIA"),
            description: "6061-T6 2in Round Bar (12 ft = 144 in)".into(),
            ordered_qty: d("144"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::In,
            unit_price: unit_price_6dp,
            weight_kg_per_unit: Some(d("0.140")),
            wbs_id: None,
            expected_delivery: Some(today),
        }],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(po_full.total_ordered().unwrap().amount, d("192.00"));
    assert_eq!(po_full.lines[0].unit_cost(Currency::USD).amount, d("1.333333"));
    po_full.approve(&admin, &store, "w1").unwrap();

    let (gr_full, gr_full_je) = po_full
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-BAR-FULL".into(),
                receipt_date: today,
                delivery_note: Some("RYERSON-H88412".into()),
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("144"),
                    lot_id: Some(LotId::new("AL6061-H88412")),
                    storage_location: Some("RACK-BAR-A1".into()),
                }],
            },
            &admin,
            &store,
            "w1",
        )
        .unwrap();
    assert_eq!(gr_full.lines[0].unit_price, d("1.333333"));
    assert_eq!(gr_full.total_value().unwrap().amount, d("192.00"));

    let inv_full = VendorInvoice {
        invoice_id: "INV-RYERSON-1".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-RYERSON"),
        po_id: po_full.id.clone(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("BAR-6061-2DIA"),
            invoiced_qty: d("144"),
            invoiced_unit_price: d("1.333333"),
            invoiced_amount: Some(d("192.00")),
        }],
    };
    let res_full = match_and_post_vendor_invoice(
        &mut po_full,
        &inv_full,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    let inv_full_je = match &res_full {
        ThreeWayMatchResult::Matched { journal_entry, .. } => journal_entry,
        other => panic!("expected exact Matched for 6-dp bar stock, got {other:?}"),
    };
    let gr_ir_net_full: Decimal = [&gr_full_je, inv_full_je]
        .iter()
        .flat_map(|j| j.lines.iter())
        .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
        .map(|l| l.functional_debit - l.functional_credit)
        .sum();
    assert_eq!(gr_ir_net_full, Decimal::ZERO);

    // 2) Partial receipts creating a $0.01 cumulative rounding delta ($62.67 + $62.67 + $66.67 = $192.01)
    //    vs $192.00 invoice -> 3-way match sweeps -$0.01 cleanly to 5100 PPV so 2110 GR/IR == 0.00!
    let mut po_part = PurchaseOrder::draft(
        "PO-BAR-144-PART",
        us01.clone(),
        plant,
        VendorId::new("V-RYERSON"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("BAR-6061-2DIA"),
            description: "6061-T6 2in Round Bar".into(),
            ordered_qty: d("144"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::In,
            unit_price: d("1.333333"),
            weight_kg_per_unit: None,
            wbs_id: None,
            expected_delivery: None,
        }],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po_part.approve(&admin, &store, "w1").unwrap();
    let mut gr_jes = Vec::new();
    for (gid, qty) in [("GR-P1", "47"), ("GR-P2", "47"), ("GR-P3", "50")] {
        let (_, je) = po_part
            .receive_goods(
                GoodsReceiptRequest {
                    gr_id: gid.into(),
                    receipt_date: today,
                    delivery_note: None,
                    fx_rate_to_functional: None,
                    lines: vec![GoodsReceiptLineInput {
                        po_line_no: 1,
                        quantity_received: d(qty),
                        lot_id: None,
                        storage_location: None,
                    }],
                },
                &admin,
                &store,
                "w1",
            )
            .unwrap();
        gr_jes.push(je);
    }

    let inv_part = VendorInvoice {
        invoice_id: "INV-RYERSON-PART".into(),
        company: us01,
        vendor_id: VendorId::new("V-RYERSON"),
        po_id: po_part.id.clone(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("BAR-6061-2DIA"),
            invoiced_qty: d("144"),
            invoiced_unit_price: d("1.333333"),
            invoiced_amount: Some(d("192.00")),
        }],
    };
    let res_part = match_and_post_vendor_invoice(
        &mut po_part,
        &inv_part,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    let (ppv, inv_part_je) = match &res_part {
        ThreeWayMatchResult::MatchedWithVariance {
            total_ppv,
            journal_entry,
            ..
        } => (*total_ppv, journal_entry),
        other => panic!("expected MatchedWithVariance sweeping $0.01 penny rounding to PPV, got {other:?}"),
    };
    assert_eq!(ppv.amount, d("-0.01"));

    let mut all_jes: Vec<&bomcad_erp_core::JournalEntry> = gr_jes.iter().collect();
    all_jes.push(inv_part_je);
    let gr_ir_net_part: Decimal = all_jes
        .iter()
        .flat_map(|j| j.lines.iter())
        .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
        .map(|l| l.functional_debit - l.functional_credit)
        .sum();
    assert_eq!(
        gr_ir_net_part,
        Decimal::ZERO,
        "2110 GR/IR must clear to exact 0.00 after penny-rounding PPV sweep!"
    );
}

#[test]
fn capitalize_landed_cost_to_receipt_dhl_and_section_301_tariff_zeroes_gr_ir() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("priya-db3");
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let today = sample_date();

    // 50 pcs @ $18.50/pc = $925.00 from Shenzhen vendor
    let mut po = PurchaseOrder::draft(
        "PO-CN-PRIYA-01",
        us01.clone(),
        plant,
        VendorId::new("V-SHENZHEN-PCB"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("PCB-DRV-48V"),
            description: "48V Motor Controller PCBA".into(),
            ordered_qty: d("50"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: d("18.50"),
            weight_kg_per_unit: Some(d("0.50")),
            wbs_id: None,
            expected_delivery: Some(today),
        }],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    po.approve(&admin, &store, "w1").unwrap();

    let (gr, gr_je) = po
        .receive_goods(
            GoodsReceiptRequest {
                gr_id: "GR-CN-01".into(),
                receipt_date: today,
                delivery_note: Some("DHL-AWB-9941".into()),
                fx_rate_to_functional: None,
                lines: vec![GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("50"),
                    lot_id: Some(LotId::new("LOT-SZ-2606")),
                    storage_location: Some("RAW".into()),
                }],
            },
            &admin,
            &store,
            "w1",
        )
        .unwrap();
    assert_eq!(gr.total_value().unwrap().amount, d("925.00"));

    // Build DHL freight ($92.50, ByWeight) + 25% Section 301 China tariff ($231.25, ByValue)
    let dhl_charge = LandedCostCharge {
        id: "LC-DHL-9941".into(),
        cost_type: LandedCostType::Freight,
        description: "DHL Express Air Freight Shenzhen -> Milwaukee".into(),
        amount: Money::new(d("92.50"), Currency::USD),
        basis: AllocationBasis::ByWeight,
        vendor_id: Some(VendorId::new("V-DHL")),
        credit_account: None,
    };
    let tariff_charge = section_301_tariff_charge(
        "LC-301-CN",
        &gr,
        d("0.25"),
        "US Section 301 List 3 China Tariff (25%)",
        Some(VendorId::new("V-CBP-BROKER")),
    )
    .unwrap();
    assert_eq!(tariff_charge.amount.amount, d("231.25"));

    let cap = capitalize_landed_cost_to_receipt(
        &po,
        "GR-CN-01",
        &[dhl_charge, tariff_charge],
        today,
        None,
        &admin,
        &store,
        "w1",
    )
    .unwrap();

    // Verify FIFO unit cost jumped from $18.50 -> $24.975/pc ($24.98/pc rounded), total $1,248.75!
    assert_eq!(cap.capitalized_lines.len(), 1);
    let line_cap = &cap.capitalized_lines[0];
    assert_eq!(line_cap.base_unit_cost, d("18.50"));
    assert_eq!(line_cap.allocated_landed_cost.amount, d("323.75"));
    assert_eq!(line_cap.landed_unit_cost_adder, d("6.475"));
    assert_eq!(line_cap.capitalized_unit_cost, d("24.975"));
    assert_eq!(line_cap.capitalized_unit_cost_money.amount, d("24.98"));
    assert_eq!(line_cap.capitalized_extended_value.amount, d("1248.75"));

    // Verify balanced journal: Dr 1300 Raw Inventory $323.75 / Cr 2110 GR/IR $323.75
    cap.journal_entry.validate_balanced().unwrap();
    let dr_1300: Decimal = cap
        .journal_entry
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::INVENTORY_RAW)
        .map(|l| l.functional_debit)
        .sum();
    let cr_2110: Decimal = cap
        .journal_entry
        .lines
        .iter()
        .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
        .map(|l| l.functional_credit)
        .sum();
    assert_eq!(dr_1300, d("323.75"));
    assert_eq!(cr_2110, d("323.75"));

    // Replaying PO from store preserves capitalized FIFO unit cost!
    let replayed = PurchaseOrder::replay_from_store_for_company(&store, &us01, &po.id).unwrap();
    let replayed_costs = replayed.capitalized_line_costs(&store, "GR-CN-01").unwrap();
    assert_eq!(replayed_costs[0].capitalized_unit_cost, d("24.975"));
    assert_eq!(replayed_costs[0].capitalized_unit_cost_money.amount, d("24.98"));

    // Now match ALL 3 vendor bills: Shenzhen product ($925.00), DHL freight ($92.50),
    // and CBP Section 301 tariff ($231.28 — $0.03 broker rounding delta swept to 5100 PPV!)
    let prod_inv = VendorInvoice {
        invoice_id: "INV-SZ-01".into(),
        company: us01.clone(),
        vendor_id: VendorId::new("V-SHENZHEN-PCB"),
        po_id: po.id.clone(),
        invoice_date: today,
        posting_date: today,
        currency: Currency::USD,
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        lines: vec![VendorInvoiceLine {
            line_no: 1,
            po_line_no: 1,
            part_id: PartId::new("PCB-DRV-48V"),
            invoiced_qty: d("50"),
            invoiced_unit_price: d("18.50"),
            invoiced_amount: Some(d("925.00")),
        }],
    };
    let prod_match = match_and_post_vendor_invoice(
        &mut po,
        &prod_inv,
        &MatchTolerance::strict(),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    let prod_je = match &prod_match {
        ThreeWayMatchResult::Matched { journal_entry, .. } => journal_entry,
        other => panic!("expected Matched for product bill, got {other:?}"),
    };

    let dhl_match = match_landed_cost_invoice(
        &po,
        &LandedCostInvoice {
            invoice_id: "INV-DHL-9941".into(),
            company: us01.clone(),
            po_id: po.id.clone(),
            charge_id: "LC-DHL-9941".into(),
            vendor_id: VendorId::new("V-DHL"),
            invoice_date: today,
            posting_date: today,
            billed_amount: Money::new(d("92.50"), Currency::USD),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
        },
        d("5.00"),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(dhl_match.variance_ppv.amount, Decimal::ZERO);

    let cbp_match = match_landed_cost_invoice(
        &po,
        &LandedCostInvoice {
            invoice_id: "INV-CBP-301".into(),
            company: us01,
            po_id: po.id.clone(),
            charge_id: "LC-301-CN".into(),
            vendor_id: VendorId::new("V-CBP-BROKER"),
            invoice_date: today,
            posting_date: today,
            billed_amount: Money::new(d("231.28"), Currency::USD),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
        },
        d("5.00"),
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(cbp_match.variance_ppv.amount, d("0.03"));

    // Duplicate invoice on same landed cost charge MUST fail!
    assert!(match_landed_cost_invoice(
        &po,
        &LandedCostInvoice {
            invoice_id: "INV-CBP-301-DUP".into(),
            company: po.company.clone(),
            po_id: po.id.clone(),
            charge_id: "LC-301-CN".into(),
            vendor_id: VendorId::new("V-CBP-BROKER"),
            invoice_date: today,
            posting_date: today,
            billed_amount: Money::new(d("231.25"), Currency::USD),
            functional_currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
        },
        d("5.00"),
        &admin,
        &store,
        "w1",
    )
    .is_err());

    // Across ALL 5 journals (GR + Landed Cost Cap + Product Bill + DHL Bill + CBP Bill):
    // 2110 GR/IR MUST net to EXACT 0.00!
    let gr_ir_net: Decimal = [
        &gr_je,
        &cap.journal_entry,
        prod_je,
        &dhl_match.journal_entry,
        &cbp_match.journal_entry,
    ]
    .iter()
    .flat_map(|j| j.lines.iter())
    .filter(|l| l.account.as_str() == accounts::GR_IR_CLEARING)
    .map(|l| l.functional_debit - l.functional_credit)
    .sum();
    assert_eq!(gr_ir_net, Decimal::ZERO, "2110 GR/IR must be exact 0.00!");
}

#[test]
fn purchase_requisition_lifecycle_and_live_po_update_cancel() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("marcus-md14");
    let us01 = CompanyCode::new("US01");
    let plant = PlantId::new("US-01");
    let today = sample_date();

    // Seed SourcingCatalog with Vendor + PIR for auto-sourcing on PR -> PO conversion
    let mut catalog = SourcingCatalog::new();
    catalog
        .upsert_vendor(
            make_vendor("V-ACME-IND", "Acme Industrial", "US", Currency::USD, 1),
            &us01,
            Some(plant.clone()),
            &admin,
            &store,
            "w1",
        )
        .unwrap();
    catalog
        .upsert_pir(
            make_pir(
                "PIR-BRG-01",
                "V-ACME-IND",
                "BRG-6205",
                Currency::USD,
                vec![("1", "12.50"), ("50", "10.25")],
                "10",
                "10",
                7,
                1,
                "US",
            ),
            &us01,
            Some(plant.clone()),
            &admin,
            &store,
            "w1",
        )
        .unwrap();

    // 1) Create PR (pr.created) from MRP planned order, approve (pr.approved), convert to PO (pr.converted_to_po)
    let mut pr = PurchaseRequisition::create(
        "PR-MD14-001",
        us01.clone(),
        plant.clone(),
        Currency::USD,
        Some("MRP-RUN-20260615".into()),
        Some("PLORD-9001".into()),
        vec![
            PurchaseRequisitionLine {
                line_no: 1,
                part_id: PartId::new("BRG-6205"),
                description: "6205-2RS Ball Bearing".into(),
                quantity: d("55"), // PIR pack_size=10 -> rounds to 60 @ $10.25
                unit: Unit::Ea,
                estimated_unit_price: None,
                preferred_vendor_id: None,
                wbs_id: None,
                needed_by: None,
                weight_kg_per_unit: Some(d("0.13")),
            },
            PurchaseRequisitionLine {
                line_no: 2,
                part_id: PartId::new("BAR-6061-2DIA"),
                description: "6061 Bar Stock".into(),
                quantity: d("144"),
                unit: Unit::In,
                estimated_unit_price: Some(d("1.333333")),
                preferred_vendor_id: None,
                wbs_id: Some(WbsId::new("WBS-ETO-44")),
                needed_by: Some(today),
                weight_kg_per_unit: None,
            },
        ],
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(pr.status, PurchaseRequisitionStatus::Open);

    pr.approve(&admin, &store, "w1").unwrap();
    assert_eq!(pr.status, PurchaseRequisitionStatus::Approved);

    let mut po = pr
        .convert_to_po(
            "PO-FROM-PR-001",
            None,
            Some(&catalog),
            None,
            Currency::USD,
            Decimal::ONE,
            today,
            &admin,
            &store,
            "w1",
        )
        .unwrap();
    assert_eq!(pr.status, PurchaseRequisitionStatus::ConvertedToPo);
    assert_eq!(pr.converted_po_id.as_deref(), Some("PO-FROM-PR-001"));
    assert_eq!(po.vendor_id, VendorId::new("V-ACME-IND"));
    assert_eq!(po.lines[0].ordered_qty, d("60"));
    assert_eq!(po.lines[0].unit_price, d("10.25"));
    assert_eq!(po.lines[1].unit_price, d("1.333333")); // 6-dp preserved!

    // Double conversion MUST fail!
    assert!(pr
        .convert_to_po(
            "PO-FROM-PR-DUP",
            None,
            Some(&catalog),
            None,
            Currency::USD,
            Decimal::ONE,
            today,
            &admin,
            &store,
            "w1",
        )
        .is_err());

    // Replay PR from store & list_from_store
    let replayed_pr =
        PurchaseRequisition::replay_from_store_for_company(&store, &us01, "PR-MD14-001").unwrap();
    assert_eq!(replayed_pr.status, PurchaseRequisitionStatus::ConvertedToPo);
    assert_eq!(replayed_pr.converted_po_id.as_deref(), Some("PO-FROM-PR-001"));
    assert_eq!(PurchaseRequisition::list_from_store(&store, &us01).unwrap().len(), 1);

    // 2) Live `po.updated`: amend quantity, 6-dp unit_price, add line 3, remove line 2 on Draft PO
    po.update(
        PurchaseOrderUpdate {
            line_updates: vec![PoLineUpdate {
                line_no: 1,
                ordered_qty: Some(d("80")),
                unit_price: Some(d("10.125000")),
                expected_delivery: Some(Some(NaiveDate::from_ymd_opt(2026, 7, 1).unwrap())),
                description: Some("6205-2RS Precision Ball Bearing".into()),
                wbs_id: None,
            }],
            add_lines: vec![PoLine {
                line_no: 3,
                part_id: PartId::new("SEAL-VITON-25"),
                description: "Viton Shaft Seal".into(),
                ordered_qty: d("40"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: d("2.750000"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: None,
            }],
            remove_line_nos: vec![2],
            fx_rate_to_functional: None,
            reason: "Updated batch size and swapped bar stock to separate PO".into(),
        },
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(po.lines.len(), 2);
    assert_eq!(po.lines[0].ordered_qty, d("80"));
    assert_eq!(po.lines[0].unit_price, d("10.125000"));
    assert_eq!(po.lines[1].line_no, 3);

    let replayed_po =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, &po.id).unwrap();
    assert_eq!(replayed_po.lines.len(), 2);
    assert_eq!(replayed_po.lines[0].ordered_qty, d("80"));
    assert_eq!(replayed_po.lines[0].unit_price, d("10.125000"));
    assert_eq!(replayed_po.lines[1].part_id, PartId::new("SEAL-VITON-25"));

    // Approve & receive partial (50 of 80 on line 1, 40 of 40 on line 3)
    po.approve(&admin, &store, "w1").unwrap();
    let mut stale_for_cancel = po.clone();
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-UPD-1".into(),
            receipt_date: today,
            delivery_note: None,
            fx_rate_to_functional: None,
            lines: vec![
                GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: d("50"),
                    lot_id: None,
                    storage_location: None,
                },
                GoodsReceiptLineInput {
                    po_line_no: 3,
                    quantity_received: d("40"),
                    lot_id: None,
                    storage_location: None,
                },
            ],
        },
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(po.status, PoStatus::PartiallyReceived);

    // Stale handle MUST NOT cancel a PO that already received goods in store!
    assert!(stale_for_cancel
        .cancel("stale attempt", &admin, &store, "w2")
        .is_err());

    // Mutating unit_price on an already-received line MUST fail!
    assert!(po
        .update(
            PurchaseOrderUpdate {
                line_updates: vec![PoLineUpdate {
                    line_no: 1,
                    ordered_qty: None,
                    unit_price: Some(d("9.00")),
                    expected_delivery: None,
                    description: None,
                    wbs_id: None,
                }],
                add_lines: vec![],
                remove_line_nos: vec![],
                fx_rate_to_functional: None,
                reason: "illegal price change after GR".into(),
            },
            &admin,
            &store,
            "w1",
        )
        .is_err());

    // Short-closing line 1 ordered_qty down to received_qty (50) transitions PartiallyReceived -> Received!
    po.update(
        PurchaseOrderUpdate {
            line_updates: vec![PoLineUpdate {
                line_no: 1,
                ordered_qty: Some(d("50")),
                unit_price: None,
                expected_delivery: None,
                description: None,
                wbs_id: None,
            }],
            add_lines: vec![],
            remove_line_nos: vec![],
            fx_rate_to_functional: None,
            reason: "Short-close remaining 30 pcs per vendor backorder cancellation".into(),
        },
        &admin,
        &store,
        "w1",
    )
    .unwrap();
    assert_eq!(po.status, PoStatus::Received);
    let replayed_short =
        PurchaseOrder::replay_from_store_for_company(&store, &us01, &po.id).unwrap();
    assert_eq!(replayed_short.status, PoStatus::Received);
    assert_eq!(replayed_short.lines[0].ordered_qty, d("50"));
}
