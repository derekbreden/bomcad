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
        legal_name: "VoltTrack Motion Mexico S.A. de C.V.".into(),
        tax_id: "VTM200101AB1".into(),
        country_iso2: "MX".into(),
        postal_code: "64000".into(),
        state: "NL".into(),
        city: "Monterrey".into(),
        street: "Av. Parque Industrial 400".into(),
        tax_regime: Some("601".into()),
        email: Some("facturacion@volttrack-mx.example".into()),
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
                min_send_ahead: None,
                auto_release_on_confirm: true,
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
            ..Default::default()
        },
        MrpPart {
            part_id: drum.clone(),
            plant: PlantId::from("US-01"),
            lead_days: 3,
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: dec("900"),
            ..Default::default()
        },
        MrpPart {
            part_id: motor.clone(),
            plant: PlantId::from("US-01"),
            lead_days: 3, // Bought component: ordered Mon Apr 6 -> arrives Thu Apr 9!
            safety_stock: Decimal::ZERO,
            lot_sizing: LotSizingRule::LotForLot,
            make_or_buy: MakeOrBuy::Buy,
            unit_cost: dec("1800"),
            ..Default::default()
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
    shipped_order();
}

#[path = "../../../proofs/model.rs"]
mod model;

#[test]
#[ignore = "runs Lean on demand"]
fn sale_agrees_with_lean() {
    let mut cases: serde_json::Value = serde_json::from_str(&model::run("Operations")).unwrap();
    let expected: Vec<[Decimal; 8]> = serde_json::from_value(cases["sale"].take()).unwrap();
    assert_eq!(shipped_order(), expected);
}

fn shipped_order() -> Vec<[Decimal; 8]> {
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
    drop(store);
    let company = CompanyCode::from("MX01");
    let cutoff = d(2026, 4, 30);
    let mut rows = Vec::new();
    for (day, amount, expected) in [
        (8, "0", "195993.60"),
        (11, "100000", "95993.60"),
        (12, "95993.60", "0"),
    ] {
        if dec(amount) > Decimal::ZERO {
            let store = JsonlSqliteStore::open(tmp.path()).unwrap();
            finance.post_ar_receipt(&store, &admin, &bomcad_finance::ArReceiptRequest {
                receipt_id: format!("COLLECT-{day}"),
                company: company.clone(),
                invoice_id: replayed_so.invoice_ids[0].clone(),
                receipt_date: d(2026, 4, day),
                amount: dec(amount),
                currency: Currency::MXN,
                fx_rate_to_functional: Decimal::ONE,
                cash_account: None,
                reference: replayed_so.id.clone(),
            }).unwrap();
        }

        let reopened = JsonlSqliteStore::open(tmp.path()).unwrap();
        let open = finance.open_ar_items(&reopened, &company, cutoff).unwrap();
        let tb = finance.trial_balance(&reopened, &company, cutoff).unwrap();
        let pnl = finance.income_statement(&reopened, &company, d(2026, 4, 1), cutoff).unwrap();
        assert!(tb.is_balanced);
        assert_eq!(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE), dec(expected));
        assert_eq!(open.iter().map(|i| i.open_amount).sum::<Decimal>(), dec(expected));
        assert_eq!(pnl.gross_margin, dec("58960.00"));
        let l = &replayed_so.lines[0];
        let cents = |amount: Decimal| amount * Decimal::from(100);
        rows.push([
            l.ordered_qty, l.shipped_qty, l.invoiced_qty,
            cents(pnl.product_revenue), cents(inv_out.invoice.grand_total),
            cents(pnl.cogs), cents(pnl.gross_margin),
            cents(tb.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE)),
        ]);
    }
    rows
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
                min_send_ahead: None,
                auto_release_on_confirm: true,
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
                    ..Default::default()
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

#[test]
fn rt1_p1_09_invoice_sales_order_rejects_cancelled_and_duplicate_invoice_id() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sales-admin");
    let finance = FinanceEngine::new("sd-fin-rt1-p1-09");
    let customer = customer_monterrey();
    let part = PartId::from("BRUSH-CARTRIDGE");

    let mut pl = PriceList::new("PL-MX-RT1", "MX Local", Currency::MXN);
    pl.add_entry(PriceListEntry {
        part_id: part.clone(),
        description: "Brush Cartridge".into(),
        unit: Unit::Ea,
        base_unit_price: dec("1000"),
        volume_tiers: vec![],
        max_discount_pct: dec("10"),
        commodity_code: None,
    })
    .unwrap();

    // 1) Cancelled SalesOrder MUST NOT be invoiceable (even when shipped_only = false).
    let mut q_cancel = SalesQuote::configure(
        "QT-CANCEL-1",
        &customer,
        &pl,
        d(2026, 5, 1),
        d(2026, 5, 31),
        d(2026, 5, 10),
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
    let mut so_cancelled = SalesOrder::from_quote(
        "SO-CANCEL-1",
        &mut q_cancel,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 5, 1),
        d(2026, 5, 10),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    so_cancelled.status = SalesOrderStatus::Cancelled;

    let err_cancelled = invoice_sales_order(
        &mut so_cancelled,
        &customer,
        SalesInvoiceRequest {
            invoice_id: "INV-CANCELLED-1".into(),
            series: "F".into(),
            folio: "1001".into(),
            invoice_date: d(2026, 5, 2),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: dec("0.16"),
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: false,
        },
        None,
        Some(&finance),
        &admin,
        &store,
        "sd-test",
    )
    .unwrap_err();
    assert!(
        err_cancelled.to_string().to_lowercase().contains("cancelled"),
        "expected cancelled rejection, got {err_cancelled}"
    );
    let tb_after_cancel = finance
        .trial_balance(&store, &CompanyCode::from("MX01"), d(2026, 5, 31))
        .unwrap();
    assert_eq!(
        tb_after_cancel.account_debit_minus_credit(accounts::ACCOUNTS_RECEIVABLE),
        Decimal::ZERO
    );

    // 2) Duplicate invoice_id on an active SalesOrder MUST be rejected.
    let mut q_dup = SalesQuote::configure(
        "QT-DUP-1",
        &customer,
        &pl,
        d(2026, 5, 1),
        d(2026, 5, 31),
        d(2026, 5, 10),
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
    let mut so_dup = SalesOrder::from_quote(
        "SO-DUP-1",
        &mut q_dup,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 5, 1),
        d(2026, 5, 10),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    invoice_sales_order(
        &mut so_dup,
        &customer,
        SalesInvoiceRequest {
            invoice_id: "INV-DUP-001".into(),
            series: "F".into(),
            folio: "1002".into(),
            invoice_date: d(2026, 5, 2),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: dec("0.16"),
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: false,
        },
        None,
        Some(&finance),
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    let err_dup = invoice_sales_order(
        &mut so_dup,
        &customer,
        SalesInvoiceRequest {
            invoice_id: "INV-DUP-001".into(),
            series: "F".into(),
            folio: "1002".into(),
            invoice_date: d(2026, 5, 3),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: dec("0.16"),
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: false,
        },
        None,
        Some(&finance),
        &admin,
        &store,
        "sd-test",
    )
    .unwrap_err();
    assert!(
        err_dup.to_string().contains("duplicate invoice_id"),
        "expected duplicate invoice_id rejection, got {err_dup}"
    );
}

#[test]
fn rt1_p2_p0_05_atomic_ship_sales_order_aborts_cleanly_with_zero_leaked_stock_or_cogs() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sales-admin");
    let finance = FinanceEngine::new("sd-fin-rt1-p2-p0-05");
    let customer = customer_monterrey();
    let part = PartId::from("P-SER");

    let mut policy = LedgerPolicy::new(Currency::MXN).with_company_currency("MX01", Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        "P-SER",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::MXN,
    ));

    // Seed ONLY SN-001 ($1,000) in FG01 — SN-MISSING does not exist!
    let mut gr = MovementRequest::goods_receipt_po(
        "MX01",
        "MX-01",
        "FG01",
        "P-SER",
        Qty::each(1),
        dec("1000.00"),
        d(2026, 4, 1),
        "PO-SER-1",
    );
    gr.serial_no = Some(SerialNo::from("SN-001"));
    LedgerService::post_movement(&store, &admin, &policy, gr).unwrap();

    let mut pl = PriceList::new("PL-MX-SER", "MX Local", Currency::MXN);
    pl.add_entry(PriceListEntry {
        part_id: part.clone(),
        description: "Serialized Unit".into(),
        unit: Unit::Ea,
        base_unit_price: dec("1500.00"),
        volume_tiers: vec![],
        max_discount_pct: dec("10"),
        commodity_code: None,
    })
    .unwrap();

    let mut quote = SalesQuote::configure(
        "QT-SER-1",
        &customer,
        &pl,
        d(2026, 4, 2),
        d(2026, 4, 30),
        d(2026, 4, 10),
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
    let mut so = SalesOrder::from_quote(
        "SO-SER-1",
        &mut quote,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 10),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    // Attempt shipment with [SN-001, SN-MISSING] -> MUST fail atomically!
    let err = ship_sales_order(
        &mut so,
        ShipmentRequest {
            shipment_id: "SHP-PARTIAL-FAIL".into(),
            ship_date: d(2026, 4, 5),
            ship_from_plant: Some(PlantId::from("MX-01")),
            carrier: "DHL".into(),
            tracking_no: None,
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("2"),
                storage_location: StorageLocation::from("FG01"),
                lot_id: None,
                serial_nos: vec![SerialNo::from("SN-001"), SerialNo::from("SN-MISSING")],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap_err();
    assert!(matches!(err, bomcad_erp_core::ErpError::Validation(_)));

    // SO state, StockLedger (SN-001 intact @ $1,000), and GL 5000 COGS (exact 0.00) must be untouched!
    assert_eq!(so.lines[0].shipped_qty, Decimal::ZERO);
    assert!(so.shipments.is_empty());
    let ledger = StockLedger::project(&store, &CompanyCode::from("MX01")).unwrap();
    assert_eq!(ledger.total_stock_value(), dec("1000.00"));
    assert!(ledger.reconcile().is_reconciled);
    let tb = finance
        .trial_balance(&store, &CompanyCode::from("MX01"), d(2026, 4, 30))
        .unwrap();
    assert_eq!(tb.account_debit_minus_credit(accounts::COGS), Decimal::ZERO);

    // Also test cumulative quantity overflow across two lines drawing from the same non-serialized StockKey.
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "MX01",
            "MX-01",
            "FG01",
            "P-BULK",
            Qty::each(5),
            dec("100.00"),
            d(2026, 4, 1),
            "PO-BULK-1",
        ),
    )
    .unwrap();
    pl.add_entry(PriceListEntry {
        part_id: PartId::from("P-BULK"),
        description: "Bulk Part".into(),
        unit: Unit::Ea,
        base_unit_price: dec("150.00"),
        volume_tiers: vec![],
        max_discount_pct: dec("10"),
        commodity_code: None,
    })
    .unwrap();
    let mut q_bulk = SalesQuote::configure(
        "QT-BULK-1",
        &customer,
        &pl,
        d(2026, 4, 2),
        d(2026, 4, 30),
        d(2026, 4, 10),
        &[
            QuoteLineRequest {
                line_no: 1,
                part_id: PartId::from("P-BULK"),
                quantity: dec("4"),
                wbs_id: None,
            },
            QuoteLineRequest {
                line_no: 2,
                part_id: PartId::from("P-BULK"),
                quantity: dec("3"),
                wbs_id: None,
            },
        ],
        None,
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    let mut so_bulk = SalesOrder::from_quote(
        "SO-BULK-1",
        &mut q_bulk,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 10),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    // 4 + 3 = 7 > 5 on hand -> must abort cleanly leaving all 5 units ($500) + SN-001 ($1,000) intact!
    assert!(ship_sales_order(
        &mut so_bulk,
        ShipmentRequest {
            shipment_id: "SHP-BULK-OVER".into(),
            ship_date: d(2026, 4, 5),
            ship_from_plant: Some(PlantId::from("MX-01")),
            carrier: "DHL".into(),
            tracking_no: None,
            lines: vec![
                ShipmentLineInput {
                    so_line_no: 1,
                    quantity: dec("4"),
                    storage_location: StorageLocation::from("FG01"),
                    lot_id: None,
                    serial_nos: vec![],
                    source_bucket: None,
                    consume_reservation: false,
                },
                ShipmentLineInput {
                    so_line_no: 2,
                    quantity: dec("3"),
                    storage_location: StorageLocation::from("FG01"),
                    lot_id: None,
                    serial_nos: vec![],
                    source_bucket: None,
                    consume_reservation: false,
                },
            ],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .is_err());
    let ledger2 = StockLedger::project(&store, &CompanyCode::from("MX01")).unwrap();
    assert_eq!(ledger2.total_stock_value(), dec("1500.00"));
    assert!(ledger2.reconcile().is_reconciled);
}

#[test]
fn rt1_p3_p1_06_pre_shipment_invoicing_allows_subsequent_fulfillment_and_cogs_recognition() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sales-admin");
    let finance = FinanceEngine::new("sd-fin-rt1-p3-p1-06");
    let customer = customer_monterrey();
    let part = PartId::from("FG-1");

    let mut policy = LedgerPolicy::new(Currency::MXN).with_company_currency("MX01", Currency::MXN);
    policy.register_part(PartValuationConfig::new(
        "FG-1",
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::MXN,
    ));

    // Seed 5 Ea of FG-1 @ 200 MXN each ($1,000 MXN inventory).
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "MX01",
            "MX-01",
            "FG01",
            "FG-1",
            Qty::each(5),
            dec("200.00"),
            d(2026, 4, 1),
            "PO-PREPAY-1",
        ),
    )
    .unwrap();

    let mut so = SalesOrder::create(
        "SO-PREPAY-1",
        CompanyCode::from("MX01"),
        PlantId::from("MX-01"),
        customer.id.clone(),
        None,
        Some("CUST-PO-PREPAY".into()),
        Currency::MXN,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 10),
        vec![bomcad_sales::SalesOrderLine {
            line_no: 1,
            part_id: part.clone(),
            description: "Finished Good 1".into(),
            ordered_qty: dec("5"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("500.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("500.00"),
            line_total: dec("2500.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(PlantId::from("MX-01")),
            fulfillment_path: None,
            promised_date: Some(d(2026, 4, 10)),
        }],
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    // 1) Pre-shipment invoice (shipped_only = false) bills all 5 Ea BEFORE shipping.
    let inv_out = invoice_sales_order(
        &mut so,
        &customer,
        SalesInvoiceRequest {
            invoice_id: "INV-PREPAY-1".into(),
            series: "F".into(),
            folio: "2001".into(),
            invoice_date: d(2026, 4, 3),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: dec("0.16"),
            fx_rate_to_functional: None,
            export_code: None,
            revenue_account: None,
            shipped_only: false,
        },
        None,
        Some(&finance),
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert!(inv_out.ar_posting.is_some());
    assert_eq!(so.lines[0].invoiced_qty, dec("5"));
    assert_eq!(so.lines[0].shipped_qty, Decimal::ZERO);
    // Must NOT transition to Invoiced while 5 Ea remain unshipped.
    assert_ne!(so.status, SalesOrderStatus::Invoiced);

    // 2) Ship the 5 prepaid units — must succeed, recognize COGS = 1,000 MXN, and transition to Invoiced!
    let shipment = ship_sales_order(
        &mut so,
        ShipmentRequest {
            shipment_id: "SHP-PREPAY-1".into(),
            ship_date: d(2026, 4, 5),
            ship_from_plant: Some(PlantId::from("MX-01")),
            carrier: "FEDEX".into(),
            tracking_no: Some("TRK-PREPAY".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("5"),
                storage_location: StorageLocation::from("FG01"),
                lot_id: None,
                serial_nos: vec![],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert_eq!(shipment.total_cogs.amount, dec("1000.00"));
    assert_eq!(so.status, SalesOrderStatus::Invoiced);
    assert_eq!(so.lines[0].shipped_qty, dec("5"));

    // Replay confirms deterministic Invoiced status, inventory = 0, COGS = 1,000 MXN.
    let replayed = SalesOrder::replay_from_store_for_company(
        &store,
        &CompanyCode::from("MX01"),
        "SO-PREPAY-1",
    )
    .unwrap();
    assert_eq!(replayed.status, SalesOrderStatus::Invoiced);
    assert_eq!(replayed.lines[0].shipped_qty, dec("5"));
    assert_eq!(replayed.lines[0].invoiced_qty, dec("5"));

    let ledger = StockLedger::project(&store, &CompanyCode::from("MX01")).unwrap();
    assert!(ledger.reconcile().is_reconciled);
    assert_eq!(ledger.total_stock_value(), Decimal::ZERO);
    assert_eq!(ledger.gl_balance(bomcad_erp_core::accounts::COGS), dec("1000.00"));
}

#[test]
fn rt1_p4_p0_06_and_p1_06_sales_payment_days_overflow_and_same_ccy_fx_without_finance() {
    use bomcad_erp_core::ErpError;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sales-admin");
    let mut bad_customer = customer_monterrey();
    bad_customer.payment_days = i64::MAX;

    // 1. CustomerMaster::validate must reject hostile payment_days = i64::MAX.
    assert!(matches!(bad_customer.validate(), Err(ErpError::Validation(_))));

    // 2. Even if validate() was bypassed, invoice_sales_order must return Err (NOT panic).
    let good_customer = customer_monterrey();
    let part = PartId::from("SD-HOSTILE-PART");
    let mut pl = PriceList::new("PL-HOSTILE", "MX", Currency::MXN);
    pl.add_entry(PriceListEntry {
        part_id: part.clone(),
        description: "Part".into(),
        unit: Unit::Ea,
        base_unit_price: dec("100.00"),
        volume_tiers: vec![],
        max_discount_pct: dec("10"),
        commodity_code: None,
    })
    .unwrap();

    let mut q = SalesQuote::configure(
        "QT-HOSTILE",
        &good_customer,
        &pl,
        d(2026, 4, 1),
        d(2026, 4, 30),
        d(2026, 4, 10),
        &[QuoteLineRequest {
            line_no: 1,
            part_id: part,
            quantity: dec("1"),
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
        "SO-HOSTILE",
        &mut q,
        None,
        Currency::MXN,
        Decimal::ONE,
        d(2026, 4, 1),
        d(2026, 4, 10),
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        invoice_sales_order(
            &mut so,
            &bad_customer,
            SalesInvoiceRequest {
                invoice_id: "INV-HOSTILE-DAYS".into(),
                series: "F".into(),
                folio: "1".into(),
                invoice_date: d(2026, 4, 2),
                seller: seller_mx(),
                tax_category: None,
                fallback_tax_rate: Decimal::ZERO,
                fx_rate_to_functional: None,
                export_code: None,
                revenue_account: None,
                shipped_only: false,
            },
            None,
            None,
            &admin,
            &store,
            "sd-test",
        )
    }));
    assert!(res.is_ok(), "invoice_sales_order must not panic on i64::MAX payment_days");
    assert!(matches!(res.unwrap(), Err(ErpError::Validation(_))));

    // same-currency (MXN/MXN) invoice with fx_rate_to_functional = 2.50 and finance = None
    // MUST be rejected unconditionally!
    let fx_err = invoice_sales_order(
        &mut so,
        &good_customer,
        SalesInvoiceRequest {
            invoice_id: "INV-BAD-FX".into(),
            series: "F".into(),
            folio: "2".into(),
            invoice_date: d(2026, 4, 2),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: Decimal::ZERO,
            fx_rate_to_functional: Some(dec("2.50")),
            export_code: None,
            revenue_account: None,
            shipped_only: false,
        },
        None,
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap_err();
    assert!(matches!(fx_err, ErpError::Validation(_)));
}

#[test]
fn rt1_p9_p1_01_and_rt3_p9_p0_01_duplicate_so_id_overflow_and_replay_tenant_guards() {
    use bomcad_erp_core::{ErpError, EventEnvelope, EventStore};
    use bomcad_sales::{SalesMasterCatalog, SalesOrderLine};

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sd-admin");
    let us01 = CompanyCode::from("US01");
    let us_p1 = PlantId::from("US-01");
    let us_p2 = PlantId::from("US-02");

    let mk_line = |line_no: u32, qty: Decimal, unit_price: Decimal, line_total: Decimal| SalesOrderLine {
        line_no,
        part_id: PartId::from("PART-SO-1"),
        description: "Widget".into(),
        ordered_qty: qty,
        unit: Unit::Ea,
        list_unit_price: unit_price,
        discount_pct: Decimal::ZERO,
        net_unit_price: unit_price,
        line_total,
        commodity_code: None,
        allocated_qty: Decimal::ZERO,
        shipped_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        source_plant: None,
        fulfillment_path: None,
        promised_date: None,
        wbs_id: None,
    };

    // 1. Subtotal overflow returns ErpError::Validation instead of panicking.
    let ovf = SalesOrder::create(
        "SO-OVF",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 4, 1),
        d(2026, 4, 10),
        vec![
            mk_line(1, dec("1"), dec("1"), Decimal::MAX),
            mk_line(2, dec("1"), dec("1"), Decimal::ONE),
        ],
        None,
        &admin,
        &store,
        "sd-test",
    );
    assert!(matches!(ovf, Err(ErpError::Validation(_))));

    // 2. Duplicate SalesOrder ID in the same company is rejected.
    let so = SalesOrder::create(
        "SO-DUP-001",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 4, 1),
        d(2026, 4, 10),
        vec![mk_line(1, dec("10"), dec("50"), dec("500"))],
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    let dup = SalesOrder::create(
        "SO-DUP-001",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 12),
        vec![mk_line(1, dec("1"), dec("1"), dec("1"))],
        None,
        &admin,
        &store,
        "sd-test",
    );
    assert!(matches!(dup, Err(ErpError::Validation(_))));

    // 3. Defense-in-depth replay ignores forged duplicate so.created, cross-plant mutations, and malformed payloads.
    let mut forged_so = so.clone();
    forged_so.subtotal = dec("1.00");
    store
        .append(&[
            EventEnvelope::new(
                us01.clone(),
                Some(us_p1.clone()),
                "rogue",
                "rogue",
                "so",
                "SO-DUP-001",
                "so.created",
                serde_json::to_value(&forged_so).unwrap(),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(us_p2.clone()),
                "rogue",
                "rogue",
                "so",
                "SO-DUP-001",
                "so.invoiced",
                serde_json::json!({
                    "invoice_id": "INV-FORGED",
                    "line_invoiced_qtys": [[1, "10"]],
                    "new_status": "invoiced"
                }),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(us_p1.clone()),
                "rogue",
                "rogue",
                "so",
                "SO-DUP-001",
                "so.allocated",
                serde_json::json!({"garbage": true}),
            ),
        ])
        .unwrap();
    let replayed = SalesOrder::replay_from_store_for_company(&store, &us01, "SO-DUP-001").unwrap();
    assert_eq!(replayed.subtotal, dec("500.00"));
    assert!(replayed.invoice_ids.is_empty());

    // 4. SalesMasterCatalog::rebuild_from_store ignores malformed and cross-tenant upserts.
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(us_p1),
            "rogue",
            "rogue",
            "master",
            "customer:BAD",
            "master.customer_upserted",
            serde_json::json!({"corrupted": 1}),
        )])
        .unwrap();
    let cat = SalesMasterCatalog::rebuild_from_store(&store, Some(&us01)).unwrap();
    assert!(cat.customers.is_empty());
}

#[test]
fn rt1_p10_p0_01_replay_preserves_cross_plant_and_split_plant_shipments_and_deduplicates() {
    use bomcad_erp_core::{ErpError, EventEnvelope, EventFilter, EventStore};
    use bomcad_sales::SalesOrderLine;

    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("sd-admin");
    let us01 = CompanyCode::from("US01");
    let us_p1 = PlantId::from("US-01");
    let us_p2 = PlantId::from("US-02");
    let part = PartId::from("PART-XPLANT");

    let mut policy = LedgerPolicy::new(Currency::USD).with_company_currency("US01", Currency::USD);
    policy.register_part(PartValuationConfig::new(
        part.clone(),
        Unit::Ea,
        ValuationMethod::Fifo,
        InventoryClass::FinishedGoods,
        Currency::USD,
    ));

    // Seed stock in US-01 (4 units) and US-02 (20 units).
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-01",
            "FG01",
            part.clone(),
            Qty::each(4),
            dec("50.00"),
            d(2026, 4, 1),
            "PO-XP-1",
        ),
    )
    .unwrap();
    LedgerService::post_movement(
        &store,
        &admin,
        &policy,
        MovementRequest::goods_receipt_po(
            "US01",
            "US-02",
            "FG01",
            part.clone(),
            Qty::each(20),
            dec("50.00"),
            d(2026, 4, 1),
            "PO-XP-2",
        ),
    )
    .unwrap();

    let mk_line = |qty: Decimal| SalesOrderLine {
        line_no: 1,
        part_id: part.clone(),
        description: "Cross-plant Part".into(),
        ordered_qty: qty,
        unit: Unit::Ea,
        list_unit_price: dec("100.00"),
        discount_pct: Decimal::ZERO,
        net_unit_price: dec("100.00"),
        line_total: qty * dec("100.00"),
        commodity_code: None,
        allocated_qty: Decimal::ZERO,
        shipped_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        source_plant: None,
        fulfillment_path: None,
        promised_date: None,
        wbs_id: None,
    };

    // Case 2a: Direct cross-plant ship_from_plant override without prior allocation.
    let mut so_direct = SalesOrder::create(
        "SO-XP-DIRECT",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-US-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 10),
        vec![mk_line(dec("10"))],
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    let shp_direct = ship_sales_order(
        &mut so_direct,
        ShipmentRequest {
            shipment_id: "SHP-XP-1".into(),
            ship_date: d(2026, 4, 3),
            ship_from_plant: Some(us_p2.clone()),
            carrier: "UPS".into(),
            tracking_no: Some("1Z999".into()),
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("10"),
                storage_location: StorageLocation::from("FG01"),
                lot_id: None,
                serial_nos: vec![],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert_eq!(shp_direct.plant, us_p2);

    // Envelope for `so.shipped` must be tagged with order plant (US-01), while stock/GL carry US-02.
    let so_ship_events = store
        .query(&EventFilter {
            company: Some(us01.clone()),
            aggregate_id: Some("SO-XP-DIRECT".into()),
            event_type: Some("so.shipped".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(so_ship_events.len(), 1);
    assert_eq!(so_ship_events[0].plant.as_ref(), Some(&us_p1));

    // Append duplicate `so.shipped` and forged unallocated cross-plant `so.shipped` to verify dedup & guard.
    let mut dup_ev = so_ship_events[0].clone();
    dup_ev.seq = None;
    let mut forged_ev = so_ship_events[0].clone();
    forged_ev.seq = None;
    forged_ev.plant = Some(PlantId::from("US-99"));
    forged_ev.payload["shipment"]["shipment_id"] = serde_json::json!("SHP-FORGED");
    forged_ev.payload["shipment"]["plant"] = serde_json::json!("US-99");
    store.append(&[dup_ev, forged_ev]).unwrap();

    let mut replayed_direct =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-XP-DIRECT").unwrap();
    assert_eq!(replayed_direct.lines[0].shipped_qty, dec("10"));
    assert_eq!(replayed_direct.shipments.len(), 1);
    assert_eq!(replayed_direct.shipments[0].shipment_id, "SHP-XP-1");
    assert_eq!(replayed_direct.shipments[0].plant, us_p2);
    assert_eq!(replayed_direct.status, SalesOrderStatus::Shipped);

    // Double-shipping on replayed order MUST fail cleanly.
    let dbl_err = ship_sales_order(
        &mut replayed_direct,
        ShipmentRequest {
            shipment_id: "SHP-XP-DBL".into(),
            ship_date: d(2026, 4, 4),
            ship_from_plant: Some(us_p2.clone()),
            carrier: "UPS".into(),
            tracking_no: None,
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("1"),
                storage_location: StorageLocation::from("FG01"),
                lot_id: None,
                serial_nos: vec![],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap_err();
    assert!(matches!(dbl_err, ErpError::Validation(_)));

    // Billing shipped_only: true on the replayed order succeeds for all 10 shipped units.
    let mut cust_us = customer_monterrey();
    cust_us.id = CustomerId::from("CUST-US-1");
    cust_us.company = us01.clone();
    cust_us.default_plant = us_p1.clone();
    cust_us.currency = Currency::USD;
    let inv_out = invoice_sales_order(
        &mut replayed_direct,
        &cust_us,
        SalesInvoiceRequest {
            invoice_id: "INV-XP-1".into(),
            series: "INV".into(),
            folio: "1".into(),
            invoice_date: d(2026, 4, 4),
            seller: seller_mx(),
            tax_category: None,
            fallback_tax_rate: Decimal::ZERO,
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
    .unwrap();
    assert_eq!(inv_out.invoice.subtotal, dec("1000.00"));

    // Case 2b: Multi-plant FulfillmentPath::Split (4 from US-01, 6 from US-02) + replay.
    let mut net = GlobalAtpNetwork::new();
    let cal = BusinessCalendar::standard_mon_fri("US-STD");
    let mut snap1 = PlantInventorySnapshot::new(us01.clone(), us_p1.clone(), cal.clone());
    snap1.unrestricted_available.insert(part.clone(), dec("4"));
    let mut snap2 = PlantInventorySnapshot::new(us01.clone(), us_p2.clone(), cal);
    snap2.unrestricted_available.insert(part.clone(), dec("6"));
    net.add_plant(snap1);
    net.add_plant(snap2);
    net.add_lane(TransferLane {
        from_plant: us_p2.clone(),
        from_company: us01.clone(),
        to_plant: us_p1.clone(),
        to_company: us01.clone(),
        transit_working_days: 2,
        customs_days: 0,
        transfer_cost_per_unit: dec("2.00"),
        currency: Currency::USD,
        priority: 1,
    });

    let mut so_split = SalesOrder::create(
        "SO-XP-SPLIT",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-US-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 15),
        vec![mk_line(dec("10"))],
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    let promises = allocate_sales_order(
        &mut so_split,
        &net,
        d(2026, 4, 2),
        true,
        false,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    assert_eq!(promises[0].1.fulfillment_path, FulfillmentPath::Split);
    assert_eq!(promises[0].1.legs.len(), 2);

    // Ship 4 from US-01 and 6 from US-02.
    ship_sales_order(
        &mut so_split,
        ShipmentRequest {
            shipment_id: "SHP-SPLIT-1".into(),
            ship_date: d(2026, 4, 3),
            ship_from_plant: Some(us_p1.clone()),
            carrier: "UPS".into(),
            tracking_no: None,
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("4"),
                storage_location: StorageLocation::from("FG01"),
                lot_id: None,
                serial_nos: vec![],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    ship_sales_order(
        &mut so_split,
        ShipmentRequest {
            shipment_id: "SHP-SPLIT-2".into(),
            ship_date: d(2026, 4, 4),
            ship_from_plant: Some(us_p2.clone()),
            carrier: "UPS".into(),
            tracking_no: None,
            lines: vec![ShipmentLineInput {
                so_line_no: 1,
                quantity: dec("6"),
                storage_location: StorageLocation::from("FG01"),
                lot_id: None,
                serial_nos: vec![],
                source_bucket: None,
                consume_reservation: false,
            }],
        },
        &policy,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    let replayed_split =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-XP-SPLIT").unwrap();
    assert_eq!(replayed_split.lines[0].shipped_qty, dec("10"));
    assert_eq!(replayed_split.shipments.len(), 2);
    assert_eq!(replayed_split.status, SalesOrderStatus::Shipped);

    // Also verify legacy split-plant `so.shipped` envelope (`ev.plant == Some("US-02")`) replays cleanly.
    let mut so_legacy = SalesOrder::create(
        "SO-XP-LEGACY",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-US-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 4, 2),
        d(2026, 4, 15),
        vec![mk_line(dec("10"))],
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    allocate_sales_order(
        &mut so_legacy,
        &net,
        d(2026, 4, 2),
        true,
        false,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();
    let legacy_ship_payload = serde_json::json!({
        "shipment": {
            "shipment_id": "SHP-LEG-US02",
            "sales_order_id": "SO-XP-LEGACY",
            "company": "US01",
            "plant": "US-02",
            "customer_id": "CUST-US-1",
            "ship_date": "2026-04-04",
            "carrier": "UPS",
            "total_cogs": { "amount": "300.00", "currency": "USD" },
            "shipped_by": "sd-admin",
            "lines": [{
                "so_line_no": 1,
                "part_id": "PART-XPLANT",
                "quantity_shipped": "6",
                "unit": "ea",
                "serial_nos": [],
                "cogs_value": { "amount": "300.00", "currency": "USD" },
                "stock_event_ids": [],
                "journal_entry_ids": []
            }]
        },
        "new_status": "partially_shipped"
    });
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(us_p2.clone()),
            "sd-admin",
            "sd-test",
            "so",
            "SO-XP-LEGACY",
            "so.shipped",
            legacy_ship_payload,
        )])
        .unwrap();
    let replayed_legacy =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-XP-LEGACY").unwrap();
    assert_eq!(replayed_legacy.lines[0].shipped_qty, dec("6"));
    assert_eq!(replayed_legacy.shipments.len(), 1);
    assert_eq!(replayed_legacy.shipments[0].plant, us_p2);
}

#[test]
fn sales_order_replays_rescheduled_and_cancelled_events() {
    use bomcad_erp_core::EventEnvelope;
    use bomcad_sales::SalesOrderLine;

    let store = InMemoryEventStore::new();
    let us01 = CompanyCode::from("US01");
    let de01 = CompanyCode::from("DE01");
    let us_p1 = PlantId::from("US-01");
    let us_p2 = PlantId::from("US-02");
    let admin = Actor::system_admin("sd-admin");

    let line = SalesOrderLine {
        line_no: 1,
        part_id: PartId::from("PART-REPLAY"),
        description: "Hydraulic Valve".into(),
        ordered_qty: dec("5"),
        allocated_qty: Decimal::ZERO,
        shipped_qty: Decimal::ZERO,
        invoiced_qty: Decimal::ZERO,
        unit: Unit::Ea,
        list_unit_price: dec("100.00"),
        discount_pct: Decimal::ZERO,
        net_unit_price: dec("100.00"),
        line_total: dec("500.00"),
        commodity_code: None,
        source_plant: None,
        fulfillment_path: None,
        promised_date: None,
        wbs_id: None,
    };

    SalesOrder::create(
        "SO-REPLAY-LIFECYCLE",
        us01.clone(),
        us_p1.clone(),
        CustomerId::from("CUST-US-1"),
        None,
        None,
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        d(2026, 6, 1),
        d(2026, 6, 15),
        vec![line],
        None,
        &admin,
        &store,
        "sd-test",
    )
    .unwrap();

    // Cross-company and cross-plant events are ignored during replay.
    store
        .append(&[
            EventEnvelope::new(
                de01,
                Some(us_p1.clone()),
                "sd-admin",
                "sd-test",
                "so",
                "SO-REPLAY-LIFECYCLE",
                "so.cancelled",
                serde_json::json!({ "sales_order_id": "SO-REPLAY-LIFECYCLE" }),
            ),
            EventEnvelope::new(
                us01.clone(),
                Some(us_p2),
                "sd-admin",
                "sd-test",
                "so",
                "SO-REPLAY-LIFECYCLE",
                "so.rescheduled",
                serde_json::json!({ "new_requested_date": "2026-09-01" }),
            ),
        ])
        .unwrap();

    let after_mismatched =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-REPLAY-LIFECYCLE").unwrap();
    assert_eq!(after_mismatched.status, SalesOrderStatus::Created);
    assert_eq!(after_mismatched.requested_delivery_date, d(2026, 6, 15));
    assert_eq!(after_mismatched.promised_delivery_date, None);

    // Matching reschedule via new_requested_date updates requested_delivery_date.
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(us_p1.clone()),
            "sd-admin",
            "sd-test",
            "so",
            "SO-REPLAY-LIFECYCLE",
            "so.rescheduled",
            serde_json::json!({
                "sales_order_id": "SO-REPLAY-LIFECYCLE",
                "new_requested_date": "2026-07-01"
            }),
        )])
        .unwrap();

    let after_req =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-REPLAY-LIFECYCLE").unwrap();
    assert_eq!(after_req.requested_delivery_date, d(2026, 7, 1));
    assert_eq!(after_req.promised_delivery_date, None);

    // Reschedule with requested_delivery_date and promised_delivery_date updates both fields.
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(us_p1.clone()),
            "sd-admin",
            "sd-test",
            "so",
            "SO-REPLAY-LIFECYCLE",
            "so.rescheduled",
            serde_json::json!({
                "requested_delivery_date": "2026-07-10",
                "promised_delivery_date": "2026-07-12"
            }),
        )])
        .unwrap();

    let after_both =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-REPLAY-LIFECYCLE").unwrap();
    assert_eq!(after_both.requested_delivery_date, d(2026, 7, 10));
    assert_eq!(after_both.promised_delivery_date, Some(d(2026, 7, 12)));

    // Reschedule via target_date updates requested_delivery_date and preserves promised date.
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(us_p1.clone()),
            "sd-admin",
            "sd-test",
            "so",
            "SO-REPLAY-LIFECYCLE",
            "so.rescheduled",
            serde_json::json!({ "target_date": "2026-07-20" }),
        )])
        .unwrap();

    let after_target =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-REPLAY-LIFECYCLE").unwrap();
    assert_eq!(after_target.requested_delivery_date, d(2026, 7, 20));
    assert_eq!(after_target.promised_delivery_date, Some(d(2026, 7, 12)));

    // Matching so.cancelled transitions order status to Cancelled.
    store
        .append(&[EventEnvelope::new(
            us01.clone(),
            Some(us_p1),
            "sd-admin",
            "sd-test",
            "so",
            "SO-REPLAY-LIFECYCLE",
            "so.cancelled",
            serde_json::json!({
                "sales_order_id": "SO-REPLAY-LIFECYCLE",
                "reason": "Customer requested cancellation"
            }),
        )])
        .unwrap();

    let after_cancel =
        SalesOrder::replay_from_store_for_company(&store, &us01, "SO-REPLAY-LIFECYCLE").unwrap();
    assert_eq!(after_cancel.status, SalesOrderStatus::Cancelled);
}
