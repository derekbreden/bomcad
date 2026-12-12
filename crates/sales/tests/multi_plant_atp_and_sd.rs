use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tempfile::TempDir;

use bomcad_erp_core::{
    Actor, BusinessCalendar, CompanyCode, ComplianceArtifact, CompliancePack, Currency, CustomerId,
    ErpResult, EventFilter, EventStore, FxTable, InMemoryEventStore, JsonlSqliteStore, LotId,
    Money, PartId, PartyTaxInfo, PlantId, Qty, Revision, SerialNo, StorageLocation,
    TaxBreakdownLine, TaxCalculationResult, TaxInvoice, Unit, ValidationReport, WbsId, accounts,
};
use bomcad_finance::FinanceEngine;
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig,
    SerialStatus, StockBucket, StockLedger, ValuationMethod,
};
use bomcad_mrp::{
    ApsConfig, BomEdge, LotSizingRule, MakeOrBuy, MrpPart, ScheduledReceipt, SupplySource,
};
use bomcad_ops::{Routing, RoutingId, RoutingOperation, WorkCenter, WorkCenterId, WorkCenterKind};
use bomcad_sales::{
    AtpQuery, CustomerMaster, CustomerTier, DiscountRule, FulfillmentLegKind, FulfillmentPath,
    GlobalAtpNetwork, PlantInventorySnapshot, PriceList, PriceListEntry, QuoteLineRequest,
    SalesInvoiceRequest, SalesMasterCatalog, SalesOrder, SalesOrderStatus, SalesQuote,
    ShipmentLineInput, ShipmentRequest, TransferLane, VolumeTier, allocate_sales_order,
    evaluate_atp_ctp, invoice_sales_order, ship_sales_order,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn seller_mx() -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: "Vahle Conductix Mexico S.A. de C.V.".into(),
        tax_id: "VCM200101AB1".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Av. Parque Industrial 400".into(),
        tax_regime: Some("601".into()),
        email: Some("facturacion@vahle-mx.example".into()),
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn customer_monterrey() -> CustomerMaster {
    CustomerMaster {
        id: CustomerId::from("CUST-MTY-AUTO"),
        company: CompanyCode::from("MX01"),
        default_plant: PlantId::from("MX-01"),
        tier: CustomerTier::Oem,
        tax_info: PartyTaxInfo {
            legal_name: "Automotriz Regiomontana S.A. de C.V.".into(),
            tax_id: "ARE150312XY9".into(),
            country_iso2: "MX".into(),
            postal_code: "66600".into(),
            state: "NL".into(),
            city: "Apodaca".into(),
            street: "Blvd. Aeroespacial 88".into(),
            tax_regime: Some("601".into()),
            email: Some("cuentas@autoreg.example".into()),
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        },
        currency: Currency::MXN,
        payment_terms: "NET30".into(),
        payment_days: 30,
        payment_method: "PPD".into(),
        payment_form: "99".into(),
        buyer_reference: Some("G03".into()),
        credit_limit: Money::new(dec("5000000"), Currency::MXN),
        price_list_id: "PL-NA-2026".into(),
        negotiated_discount_pct: dec("3"),
        active: true,
    }
}

struct MxIva16Pack;

impl CompliancePack for MxIva16Pack {
    fn jurisdiction_code(&self) -> &str {
        "MX"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        let rate = dec("0.16");
        let mut total_tax = Decimal::ZERO;
        for l in &mut invoice.lines {
            l.tax_category = "02".into();
            l.tax_rate = rate;
            l.tax_amount = (l.line_total * rate).round_dp(2);
            total_tax += l.tax_amount;
        }
        invoice.tax_total = total_tax;
        invoice.grand_total = invoice.subtotal + invoice.tax_total - invoice.withholding_total;
        Ok(TaxCalculationResult {
            jurisdiction: "MX".into(),
            breakdown: vec![TaxBreakdownLine {
                jurisdiction: "MX".into(),
                tax_type: "IVA".into(),
                category: "02".into(),
                taxable_base: invoice.subtotal,
                rate,
                amount: total_tax,
                reverse_charge: false,
            }],
            total_tax,
            total_withholding: Decimal::ZERO,
            exempt_reason: None,
        })
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        Ok(ComplianceArtifact {
            format: "CFDI-4.0".into(),
            filename: format!("{}.xml", invoice.invoice_id),
            mime_type: "application/xml".into(),
            content: b"<cfdi:Comprobante/>".to_vec(),
            fiscal_uuid: None,
            digital_signature: None,
            validation: None,
        })
    }

    fn validate_artifact(&self, _artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        Ok(ValidationReport {
            valid: true,
            validator: "test-mx".into(),
            errors: vec![],
            warnings: vec![],
        })
    }
}

#[test]
fn multi_plant_atp_eliminates_sap_b1_blind_atp_across_mx_us_de() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("planner");

    let part = PartId::from("BAR-COND-600A");
    let mut policy = LedgerPolicy::new(Currency::USD)
        .with_company_currency("US01", Currency::USD)
        .with_company_currency("DE01", Currency::EUR)
        .with_company_currency("MX01", Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        part.clone(),
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    // MX-01 has ZERO unrestricted stock — only Q-stock reserved for an ETO project (must NOT be stolen!).
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "MX01",
            "MX-01",
            "Q-PROJ",
            part.clone(),
            Qty::each(20),
            dec("5000"),
            d(2026, 4, 1),
            "PO-MX-ETO-1",
        )
        .with_bucket(StockBucket::ProjectQStock(WbsId::from("WBS-MTY-99")))
        .with_wbs("WBS-MTY-99"),
    )
    .unwrap();

    // US-01 has 25 units of unrestricted stock!
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG",
            part.clone(),
            Qty::each(25),
            dec("250"),
            d(2026, 4, 1),
            "PO-US-FG-1",
        ),
    )
    .unwrap();

    // DE-01 has 100 units of unrestricted stock!
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "DE01",
            "DE-01",
            "FG",
            part.clone(),
            Qty::each(100),
            dec("220"),
            d(2026, 4, 1),
            "PO-DE-FG-1",
        ),
    )
    .unwrap();

    let mx_ledger = StockLedger::project(&store, &CompanyCode::from("MX01")).unwrap();
    let us_ledger = StockLedger::project(&store, &CompanyCode::from("US01")).unwrap();
    let de_ledger = StockLedger::project(&store, &CompanyCode::from("DE01")).unwrap();

    let mut network = GlobalAtpNetwork::new();
    network.add_plant(PlantInventorySnapshot::from_ledger(
        &mx_ledger,
        "MX-01",
        BusinessCalendar::for_country("MX", 2026),
    ));
    network.add_plant(PlantInventorySnapshot::from_ledger(
        &us_ledger,
        "US-01",
        BusinessCalendar::for_country("US", 2026),
    ));
    network.add_plant(PlantInventorySnapshot::from_ledger(
        &de_ledger,
        "DE-01",
        BusinessCalendar::for_country("DE", 2026),
    ));

    // US-01 -> MX-01: 2 working days truck + 1 day customs = 3 working days.
    network.add_lane(TransferLane {
        from_plant: PlantId::from("US-01"),
        from_company: CompanyCode::from("US01"),
        to_plant: PlantId::from("MX-01"),
        to_company: CompanyCode::from("MX01"),
        transit_working_days: 2,
        customs_days: 1,
        transfer_cost_per_unit: dec("18"),
        currency: Currency::USD,
        priority: 1,
    });
    // DE-01 -> MX-01: 10 working days ocean/air + 2 days customs = 12 working days.
    network.add_lane(TransferLane {
        from_plant: PlantId::from("DE-01"),
        from_company: CompanyCode::from("DE01"),
        to_plant: PlantId::from("MX-01"),
        to_company: CompanyCode::from("MX01"),
        transit_working_days: 10,
        customs_days: 2,
        transfer_cost_per_unit: dec("45"),
        currency: Currency::EUR,
        priority: 2,
    });

    // Verify MX-01 sees 0 unrestricted (Q-stock protected!).
    assert_eq!(network.plants[&PlantId::from("MX-01")].available_qty(&part), Decimal::ZERO);

    // Order placed Monday 2026-04-06 at MX-01 for 10 units, requested by 2026-04-10 (Friday).
    let res = evaluate_atp_ctp(
        &network,
        &AtpQuery {
            request_id: "SO-MX-1001".into(),
            part_id: part.clone(),
            requesting_company: CompanyCode::from("MX01"),
            requesting_plant: PlantId::from("MX-01"),
            qty: dec("10"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 10),
            allow_split: true,
            allow_ctp: true,
        },
    )
    .unwrap();

    // Automatically finds US-01 stock via intercompany STO arriving Thu 2026-04-09 (Mon + 3 working days)!
    assert_eq!(res.fulfillment_path, FulfillmentPath::IntercompanySto);
    assert_eq!(res.source_plant, PlantId::from("US-01"));
    assert_eq!(res.promised_date, Some(d(2026, 4, 9)));
    assert_eq!(res.shortage_qty, Decimal::ZERO);
    assert!(res.on_time);
    assert!(res.explanation.contains("US-01"));

    // Now test large order of 40 units (> US-01's 25): split US-01 (25) + DE-01 (15) vs single DE-01 (40).
    // Both finish on the DE-01 arrival date, so single-source DE-01 wins cleanly without unnecessary split!
    let res_40 = evaluate_atp_ctp(
        &network,
        &AtpQuery {
            request_id: "SO-MX-1002".into(),
            part_id: part.clone(),
            requesting_company: CompanyCode::from("MX01"),
            requesting_plant: PlantId::from("MX-01"),
            qty: dec("40"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 30),
            allow_split: true,
            allow_ctp: false,
        },
    )
    .unwrap();
    assert_eq!(res_40.fulfillment_path, FulfillmentPath::IntercompanySto);
    assert_eq!(res_40.source_plant, PlantId::from("DE-01"));
    assert_eq!(res_40.promised_date, Some(d(2026, 4, 22))); // Mon Apr 6 + 12 working days = Wed Apr 22
    assert_eq!(res_40.shortage_qty, Decimal::ZERO);

    // Order of 115 units exceeds every single plant (US=25, DE=100) -> Multi-plant Split!
    let res_split = evaluate_atp_ctp(
        &network,
        &AtpQuery {
            request_id: "SO-MX-1003".into(),
            part_id: part,
            requesting_company: CompanyCode::from("MX01"),
            requesting_plant: PlantId::from("MX-01"),
            qty: dec("115"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 30),
            allow_split: true,
            allow_ctp: false,
        },
    )
    .unwrap();
    assert_eq!(res_split.fulfillment_path, FulfillmentPath::Split);
    assert_eq!(res_split.shortage_qty, Decimal::ZERO);
    assert_eq!(res_split.legs.len(), 2);
    assert_eq!(res_split.promised_date, Some(d(2026, 4, 22)));
}

#[test]
fn global_stockout_computes_finite_capacity_ctp_make_to_order_with_outage_and_bom_lead_time() {
    let mut network = GlobalAtpNetwork::new();
    let cal_mx = BusinessCalendar::for_country("MX", 2026);
    let cal_us = BusinessCalendar::for_country("US", 2026);

    let reel = PartId::from("REEL-MOT-200");
    let drum = PartId::from("DRUM-WELD-200");
    let motor = PartId::from("MOTOR-15KW");

    // MX-01 is a distribution branch with 0 stock and no manufacturing line.
    network.add_plant(PlantInventorySnapshot::new("MX01", "MX-01", cal_mx));

    // US-01 is the manufacturing hub, also stocked out on REEL-MOT-200 and MOTOR-15KW,
    // with 10 DRUM-WELD-200 in stock (so only MOTOR-15KW needs to be bought: 3 working days lead),
    // and finite assembly work center WC-ASM (480 min/day) with a 1-day maintenance outage on Thu 2026-04-09!
    let wc_asm = WorkCenter::new(
        "WC-ASM-US",
        "US-01",
        "Motorized Reel Assembly Bay 1",
        WorkCenterKind::Assembly,
        480,
        dec("65"),
        dec("45"),
        cal_us.clone(),
    );

    let mut routings = BTreeMap::new();
    routings.insert(
        reel.clone(),
        Routing {
            id: RoutingId::from("RTG-REEL-200"),
            part_id: reel.clone(),
            revision: Revision::from("A"),
            plant: PlantId::from("US-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::from("WC-ASM-US"),
                description: "Assemble drum, slip ring & 15kW motor".into(),
                setup_minutes: dec("120"),
                run_minutes_per_unit: dec("180"), // 4 units -> 120 + 720 = 840 min -> 2 working days!
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
    );

    let mut aps = ApsConfig::new(vec![wc_asm], routings, vec![]);
    // Maintenance outage on Thu 2026-04-09 (0 minutes available!).
    aps.set_outage(
        WorkCenterId::from("WC-ASM-US"),
        d(2026, 4, 9),
        d(2026, 4, 9),
        0,
    );

    let us_parts = vec![
        MrpPart {
            part_id: reel.clone(),
            plant: PlantId::from("US-01"),
            lead_days: 2,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Make,
            unit_cost: dec("4200"),
        },
        MrpPart {
            part_id: drum.clone(),
            plant: PlantId::from("US-01"),
            lead_days: 3,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: dec("900"),
        },
        MrpPart {
            part_id: motor.clone(),
            plant: PlantId::from("US-01"),
            lead_days: 3, // Bought component: ordered Mon Apr 6 -> arrives Thu Apr 9!
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: dec("1800"),
        },
    ];
    let us_bom = vec![
        BomEdge::new(reel.clone(), drum.clone(), Decimal::ONE),
        BomEdge::new(reel.clone(), motor.clone(), Decimal::ONE),
    ];

    let us_snap = PlantInventorySnapshot::new("US01", "US-01", cal_us)
        .with_stock(drum, dec("10"))
        .with_manufacturing(us_parts, us_bom, Some(aps));
    network.add_plant(us_snap);

    network.add_lane(TransferLane {
        from_plant: PlantId::from("US-01"),
        from_company: CompanyCode::from("US01"),
        to_plant: PlantId::from("MX-01"),
        to_company: CompanyCode::from("MX01"),
        transit_working_days: 2,
        customs_days: 1,
        transfer_cost_per_unit: dec("120"),
        currency: Currency::USD,
        priority: 1,
    });

    // Order 4 units on Mon 2026-04-06 at MX-01:
    // - Motor buy lead = 3 working days -> motor ready Thu Apr 9.
    // - Thu Apr 9 is a WC-ASM-US maintenance outage -> finite assembly starts Fri Apr 10 (480 min),
    //   finishes Mon Apr 13 (remaining 360 min)!
    // - STO transit US-01 -> MX-01 = 3 working days: Mon Apr 13 + 3 wd -> Thu Apr 16!
    let ctp = evaluate_atp_ctp(
        &network,
        &AtpQuery {
            request_id: "SO-MX-CTP-1".into(),
            part_id: reel.clone(),
            requesting_company: CompanyCode::from("MX01"),
            requesting_plant: PlantId::from("MX-01"),
            qty: dec("4"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 20),
            allow_split: true,
            allow_ctp: true,
        },
    )
    .unwrap();

    assert_eq!(ctp.fulfillment_path, FulfillmentPath::MakeToOrder);
    assert_eq!(ctp.source_plant, PlantId::from("US-01"));
    assert_eq!(ctp.promised_date, Some(d(2026, 4, 16)));
    assert_eq!(ctp.shortage_qty, Decimal::ZERO);
    assert!(ctp.on_time);
    match &ctp.legs[0].kind {
        FulfillmentLegKind::FiniteCtpMake {
            finite_start_date,
            mfg_completion_date,
            bottleneck_work_center,
            transit_days,
            ..
        } => {
            assert_eq!(*finite_start_date, d(2026, 4, 10)); // Skipped Thu Apr 9 outage!
            assert_eq!(*mfg_completion_date, d(2026, 4, 13)); // 840 min across Fri Apr 10 & Mon Apr 13!
            assert_eq!(*bottleneck_work_center, Some(WorkCenterId::from("WC-ASM-US")));
            assert_eq!(*transit_days, 3);
        }
        other => panic!("expected FiniteCtpMake leg, got {other:?}"),
    }

    // With allow_ctp = false and no scheduled receipts -> reports exact shortage_qty = 4!
    let no_ctp = evaluate_atp_ctp(
        &network,
        &AtpQuery {
            request_id: "SO-MX-NOCTP".into(),
            part_id: reel.clone(),
            requesting_company: CompanyCode::from("MX01"),
            requesting_plant: PlantId::from("MX-01"),
            qty: dec("4"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 20),
            allow_split: true,
            allow_ctp: false,
        },
    )
    .unwrap();
    assert_eq!(no_ctp.shortage_qty, dec("4"));
    assert_eq!(no_ctp.promised_date, None);
    assert!(!no_ctp.on_time);

    // If a local scheduled receipt arrives earlier (Tue Apr 14), ATP picks it over MTO (Apr 16)!
    network
        .plants
        .get_mut(&PlantId::from("MX-01"))
        .unwrap()
        .scheduled_receipts
        .push(ScheduledReceipt {
            id: "STO-INCOMING-77".into(),
            part_id: reel.clone(),
            plant: PlantId::from("MX-01"),
            source: SupplySource::StockTransferOrder,
            due_date: d(2026, 4, 14),
            qty: dec("4"),
        });

    let with_rcpt = evaluate_atp_ctp(
        &network,
        &AtpQuery {
            request_id: "SO-MX-RCPT".into(),
            part_id: reel,
            requesting_company: CompanyCode::from("MX01"),
            requesting_plant: PlantId::from("MX-01"),
            qty: dec("4"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 20),
            allow_split: true,
            allow_ctp: true,
        },
    )
    .unwrap();
    assert_eq!(with_rcpt.fulfillment_path, FulfillmentPath::LocalStock);
    assert_eq!(with_rcpt.promised_date, Some(d(2026, 4, 14)));
}

#[test]
fn full_sd_quote_to_order_serialized_shipment_cogs_and_tax_invoice_flow() {
    let tmp = TempDir::new().unwrap();
    let store = JsonlSqliteStore::open(tmp.path()).unwrap();
    let admin = Actor::system_admin("sales-mx");
    let finance = FinanceEngine::new("sd-fin");

    let part = PartId::from("REEL-MOT-400A");
    let customer = customer_monterrey();

    // 1. Price list in USD with volume tier + OEM tier discount (10%) + customer negotiated (3%)
    //    capped at max_discount_pct (12%)! Converted into customer MXN at 1 USD = 20.00 MXN!
    let mut pl = PriceList::new("PL-NA-2026", "North America 2026 Industrial", Currency::USD);
    pl.add_entry(PriceListEntry {
        part_id: part.clone(),
        description: "400A Motorized Industrial Cable Reel".into(),
        unit: Unit::Ea,
        base_unit_price: dec("5000"),
        volume_tiers: vec![
            VolumeTier {
                min_qty: dec("2"),
                unit_price: dec("4800"),
            },
            VolumeTier {
                min_qty: dec("10"),
                unit_price: dec("4500"),
            },
        ],
        max_discount_pct: dec("12"),
        commodity_code: Some("26121600".into()),
    })
    .unwrap();
    pl.add_discount_rule(DiscountRule {
        name: "OEM-TIER-10".into(),
        customer_tier: Some(CustomerTier::Oem),
        part_id: None,
        min_qty: None,
        discount_pct: dec("10"),
        valid_from: Some(d(2026, 1, 1)),
        valid_to: Some(d(2026, 12, 31)),
    })
    .unwrap();

    let mut master_cat = SalesMasterCatalog::new();
    master_cat
        .upsert_customer(customer.clone(), &admin, &store, "sd-test")
        .unwrap();
    master_cat
        .upsert_price_list(pl.clone(), &CompanyCode::from("MX01"), &admin, &store, "sd-test")
        .unwrap();

    let mut fx = FxTable::new();
    fx.add_rate(Currency::USD, Currency::MXN, dec("20.00"), d(2026, 4, 1), "BANXICO")
        .unwrap();

    // 2. Receive 2 serialized FG reels into MX-01 stock at FIFO cost 55,000 MXN each.
    let mut policy = LedgerPolicy::new(Currency::MXN)
        .with_writer("sd-ledger")
        .with_company_currency("MX01", Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        part.clone(),
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::MXN,
    ));

    for sn in ["SN-REEL-2026-001", "SN-REEL-2026-002"] {
        LedgerService::post_movement(
            &store,
            &admin,
            &policy,
            MovementRequest::goods_receipt_po(
                "MX01",
                "MX-01",
                "FG",
                part.clone(),
                Qty::each(1),
                dec("55000"),
                d(2026, 4, 2),
                "WO-MX-FG-01",
            )
            .with_lot("LOT-MX-2026-04")
            .with_serial(sn),
        )
        .unwrap();
    }

    let ledger_before = StockLedger::project(&store, &CompanyCode::from("MX01")).unwrap();
    let mut network = GlobalAtpNetwork::new();
    network.add_plant(PlantInventorySnapshot::from_ledger(
        &ledger_before,
        "MX-01",
        BusinessCalendar::for_country("MX", 2026),
    ));

    // 3. Configure Quote for 2 units:
    //    Volume tier >= 2 => $4,800 USD * 20 = 96,000 MXN list.
    //    Discounts: 10% OEM + 3% customer = 13%, capped by margin floor at 12%!
    //    Net unit price = 96,000 * 0.88 = 84,480.00 MXN; Line total (2 units) = 168,960.00 MXN!
    let mut quote = SalesQuote::configure(
        "QT-MX-2026-01",
        &customer,
        &pl,
        d(2026, 4, 6),
        d(2026, 4, 30),
        d(2026, 4, 10),
        &[QuoteLineRequest {
            line_no: 1,
            part_id: part.clone(),
            quantity: dec("2"),
            wbs_id: None,
        }],
        Some(&fx),
        Some(&network),
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert_eq!(quote.lines[0].discount_pct, dec("12"));
    assert_eq!(quote.lines[0].net_unit_price, dec("84480.00"));
    assert_eq!(quote.subtotal, dec("168960.00"));
    assert_eq!(
        quote.lines[0].atp_promise.as_ref().unwrap().fulfillment_path,
        FulfillmentPath::LocalStock
    );

    // 4. Convert Quote -> SalesOrder -> Allocate -> Serialized Shipment (601 + COGS 5000).
    let mut so = SalesOrder::from_quote(
        "SO-MX-2026-01",
        &mut quote,
        Some("PO-AUTOREG-772".into()),
        Currency::MXN,
        Decimal::ONE,
        d(2026, 4, 7),
        d(2026, 4, 10),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    let allocs = allocate_sales_order(
        &mut so,
        &network,
        d(2026, 4, 7),
        true,
        true,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert_eq!(allocs.len(), 1);
    assert_eq!(so.status, SalesOrderStatus::Allocated);

    let shipment = ship_sales_order(
        &mut so,
        ShipmentRequest {
            shipment_id: "SHP-MX-001".into(),
            ship_date: d(2026, 4, 8),
            ship_from_plant: None,
            carrier: "Estafeta Industrial".into(),
            tracking_no: Some("EST-99887766".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("2"),
                storage_location: StorageLocation::from("FG"),
                lot_id: Some(LotId::from("LOT-MX-2026-04")),
                serial_nos: vec![
                    SerialNo::from("SN-REEL-2026-001"),
                    SerialNo::from("SN-REEL-2026-002"),
                ],
                source_bucket: Some(StockBucket::Unrestricted),
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    assert_eq!(so.status, SalesOrderStatus::Shipped);
    assert_eq!(shipment.total_cogs.amount, dec("110000.00")); // 2 * 55,000 MXN
    assert_eq!(shipment.lines[0].serial_nos.len(), 2);

    // Verify serial genealogy & subledger-to-GL reconciliation!
    let ledger_after = StockLedger::project(&store, &CompanyCode::from("MX01")).unwrap();
    assert!(ledger_after.reconcile().is_reconciled);
    assert_eq!(ledger_after.gl_balance(accounts::COGS), dec("110000.00"));
    assert_eq!(ledger_after.gl_balance(accounts::INVENTORY_FG), Decimal::ZERO);
    let sn1_trace = ledger_after.trace_serial(&SerialNo::from("SN-REEL-2026-001"));
    assert!(matches!(sn1_trace.status, SerialStatus::Delivered { .. }));

    // 5. Emit canonical TaxInvoice with MX 16% IVA CompliancePack + AR posting to FinanceEngine!
    let inv_out = invoice_sales_order(
        &mut so,
        &customer,
        SalesInvoiceRequest {
            invoice_id: "F-MX-2026-0001".into(),
            series: "F".into(),
            folio: "0001".into(),
            invoice_date: d(2026, 4, 8),
            seller: seller_mx(),
            tax_category: Some("02".into()),
            fallback_tax_rate: Decimal::ZERO,
            fx_rate_to_functional: None,
            export_code: Some("01".into()),
            revenue_account: None,
            shipped_only: true,
        },
        Some(&MxIva16Pack),
        Some(&finance),
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    assert_eq!(so.status, SalesOrderStatus::Invoiced);
    assert_eq!(inv_out.invoice.subtotal, dec("168960.00"));
    assert_eq!(inv_out.invoice.tax_total, dec("27033.60")); // 16% MX IVA
    assert_eq!(inv_out.invoice.grand_total, dec("195993.60"));
    assert_eq!(inv_out.invoice.reference_so.as_deref(), Some("SO-MX-2026-01"));
    assert_eq!(inv_out.invoice.lines[0].commodity_code.as_deref(), Some("26121600"));
    assert!(inv_out.ar_posting.is_some());

    // Verify GL Trial Balance, Balance Sheet & P&L Gross Margin!
    let tb = finance
        .trial_balance(&store, &CompanyCode::from("MX01"), d(2026, 4, 30))
        .unwrap();
    assert!(tb.is_balanced);
    let bs = finance
        .balance_sheet(&store, &CompanyCode::from("MX01"), d(2026, 4, 30))
        .unwrap();
    assert!(bs.is_balanced);
    let pnl = finance
        .income_statement(&store, &CompanyCode::from("MX01"), d(2026, 4, 1), d(2026, 4, 30))
        .unwrap();
    assert_eq!(pnl.product_revenue, dec("168960.00"));
    assert_eq!(pnl.cogs, dec("110000.00"));
    assert_eq!(pnl.gross_margin, dec("58960.00"));

    // Verify deterministic replay of SalesOrder & SalesMasterCatalog from JsonlSqliteStore!
    let replayed_so = SalesOrder::replay_from_store(&store, "SO-MX-2026-01").unwrap();
    assert_eq!(replayed_so.status, SalesOrderStatus::Invoiced);
    assert_eq!(replayed_so.shipments.len(), 1);
    assert_eq!(replayed_so.invoice_ids, vec!["F-MX-2026-0001".to_string()]);

    let replayed_master =
        SalesMasterCatalog::rebuild_from_store(&store, Some(&CompanyCode::from("MX01"))).unwrap();
    assert!(replayed_master.customers.contains_key(&CustomerId::from("CUST-MTY-AUTO")));
    assert!(replayed_master.price_lists.contains_key("PL-NA-2026"));

    let so_events = store
        .query(&EventFilter {
            aggregate_type: Some("so".into()),
            aggregate_id: Some("SO-MX-2026-01".into()),
            ..Default::default()
        })
        .unwrap();
    let types: Vec<&str> = so_events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(types, vec!["so.created", "so.allocated", "so.shipped", "so.invoiced"]);
}

#[test]
fn sales_validation_guards_expired_quote_serial_mismatch_and_split_stock_plus_ctp() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sales-admin");
    let customer = customer_monterrey();
    let part = PartId::from("BRUSH-CARTRIDGE");

    let mut pl = PriceList::new("PL-MX-2026", "MX Local", Currency::MXN);
    pl.add_entry(PriceListEntry {
        part_id: part.clone(),
        description: "600A Slip Ring Brush Cartridge".into(),
        unit: Unit::Ea,
        base_unit_price: dec("1200"),
        volume_tiers: vec![],
        max_discount_pct: dec("20"),
        commodity_code: None,
    })
    .unwrap();

    // 1. Expired quote cannot convert to SalesOrder.
    let mut expired_quote = SalesQuote::configure(
        "QT-EXP-1",
        &customer,
        &pl,
        d(2026, 1, 1),
        d(2026, 1, 31),
        d(2026, 2, 10),
        &[QuoteLineRequest {
            line_no: 1,
            part_id: part.clone(),
            quantity: dec("2"),
            wbs_id: None,
        }],
        None,
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert!(SalesOrder::from_quote(
        "SO-EXP-1",
        &mut expired_quote,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 2, 5), // Past valid_until 2026-01-31!
        d(2026, 2, 15),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .is_err());

    // 2. Partial stock + partial CTP split beats making full quantity when finite capacity is constrained!
    let cal = BusinessCalendar::for_country("US", 2026);
    let wc = WorkCenter::new(
        "WC-WIND",
        "US-01",
        "Brush Molding Press",
        WorkCenterKind::Assembly,
        480, // 480 min/day -> 2 units/day at 240 min/unit
        dec("50"),
        dec("40"),
        cal.clone(),
    );
    let mut routings = BTreeMap::new();
    routings.insert(
        part.clone(),
        Routing {
            id: RoutingId::from("RTG-BRUSH"),
            part_id: part.clone(),
            revision: Revision::from("A"),
            plant: PlantId::from("US-01"),
            operations: vec![RoutingOperation {
                seq: 10,
                work_center_id: WorkCenterId::from("WC-WIND"),
                description: "Mold & sinter brush cartridge".into(),
                setup_minutes: Decimal::ZERO,
                run_minutes_per_unit: dec("240"), // 2 units/day
                queue_minutes: Decimal::ZERO,
                linked_plate_or_guide: None,
            }],
        },
    );
    let aps = ApsConfig::new(vec![wc], routings, vec![]);
    let mut net = GlobalAtpNetwork::new();
    net.add_plant(
        PlantInventorySnapshot::new("US01", "US-01", cal)
            .with_stock(part.clone(), dec("4")) // 4 on hand
            .with_manufacturing(
                vec![MrpPart {
                    part_id: part.clone(),
                    plant: PlantId::from("US-01"),
                    lead_days: 1,
                    safety_stock: Decimal::ZERO,
                    lot_sizing: LotSizingRule::LotForLot,
                    make_or_buy: MakeOrBuy::Make,
                    unit_cost: dec("300"),
                }],
                vec![],
                Some(aps),
            ),
    );

    // Demand 6 units on Mon Apr 6:
    // - Full MTO of 6 units = 1440 min = 3 days -> Wed Apr 8.
    // - Split: 4 local stock (Mon Apr 6) + 2 MTO (480 min = 1 day -> Mon Apr 6)!
    // Split wins cleanly (Mon Apr 6 vs Wed Apr 8)!
    let split_ctp = evaluate_atp_ctp(
        &net,
        &AtpQuery {
            request_id: "SO-SPLIT-CTP".into(),
            part_id: part.clone(),
            requesting_company: CompanyCode::from("US01"),
            requesting_plant: PlantId::from("US-01"),
            qty: dec("6"),
            request_date: d(2026, 4, 6),
            requested_delivery_date: d(2026, 4, 7),
            allow_split: true,
            allow_ctp: true,
        },
    )
    .unwrap();
    assert_eq!(split_ctp.fulfillment_path, FulfillmentPath::Split);
    assert_eq!(split_ctp.promised_date, Some(d(2026, 4, 6)));
    assert_eq!(split_ctp.legs.len(), 2);
    assert_eq!(split_ctp.shortage_qty, Decimal::ZERO);

    // 3. Serial number count mismatch & shipped_only invoice guard.
    let mut valid_quote = SalesQuote::configure(
        "QT-OK-1",
        &customer,
        &pl,
        d(2026, 4, 6),
        d(2026, 4, 30),
        d(2026, 4, 15),
        &[QuoteLineRequest {
            line_no: 1,
            part_id: part,
            quantity: dec("2"),
            wbs_id: None,
        }],
        None,
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    let mut so = SalesOrder::from_quote(
        "SO-GUARD-1",
        &mut valid_quote,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 4, 6),
        d(2026, 4, 15),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    // Cannot invoice shipped_only before shipping.
    assert!(invoice_sales_order(
        &mut so,
        &customer,
        SalesInvoiceRequest {
            invoice_id: "INV-EARLY".into(),
            series: "F".into(),
            folio: "99".into(),
            invoice_date: d(2026, 4, 6),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: dec("0.16"),
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: true,
        },
        None,
        None,
        &admin,
        &store,
        "sd-test",
    )
    .is_err());

    // Passing 1 serial for quantity 2 is rejected before touching inventory.
    let policy = LedgerPolicy::new(Currency::MXN).with_company_currency("MX01", Currency::MXN);
    assert!(ship_sales_order(
        &mut so,
        ShipmentRequest {
            shipment_id: "SHP-BAD-SN".into(),
            ship_date: d(2026, 4, 7),
            ship_from_plant: None,
            carrier: "DHL".into(),
            tracking_no: None,
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("2"),
                storage_location: StorageLocation::from("FG"),
                lot_id: None,
                serial_nos: vec![SerialNo::from("ONLY-ONE-SN")],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .is_err());
}
