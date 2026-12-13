use std::collections::BTreeMap;

use bomcad_erp_core::{Currency, Money};
use bomcad_ledger::StockBucket;
use bomcad_sales::sap_sd::{
    CreditHoldAssessment, CreditMemoDispute, CreditStatus, DocumentFlowCategory, DocumentFlowEdge,
    DocumentFlowGraph, DocumentFlowNode, PartnerParty, PartnerRole, PartnerSplit,
    PricingConditionLine, PricingWaterfall, ReturnOrderDisposition, ReturnOrderLine, ScheduleLine,
    VariantCharacteristicValue, VariantConfigInstance, VariantSurchargeLine,
    summarize_schedule_lines,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;

fn d(s: &str) -> Decimal {
    s.parse().expect("valid decimal")
}

fn date(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

#[test]
fn h6_06_prcd_elements_pricing_waterfall_vprs_statistical_and_kinak_inactive() {
    // Brenner-Kessler SO 0000501422 / Line 000010 (KNUMV 1000842110, EUR)
    let lines = vec![
        PricingConditionLine::new(
            10,
            1,
            "PR00",
            "Base List Price",
            d("18500.00"),
            "EUR",
            d("74000.00"),
            Currency::EUR,
        ),
        // Superseded/inactive duplicate PR00 with KINAK='Y' — MUST NOT add to total!
        PricingConditionLine::new(
            10,
            2,
            "PR00",
            "Superseded List Price (Inactive)",
            d("19200.00"),
            "EUR",
            d("76800.00"),
            Currency::EUR,
        )
        .with_inactive_reason("Y"),
        PricingConditionLine::new(
            20,
            1,
            "K004",
            "Material Discount (-6.00%)",
            d("-6.00"),
            "%",
            d("-4440.00"),
            Currency::EUR,
        ),
        PricingConditionLine::new(
            30,
            1,
            "ZK07",
            "Frame-Contract Rebate",
            d("-450.00"),
            "EUR",
            d("-1800.00"),
            Currency::EUR,
        ),
        PricingConditionLine::new(
            40,
            1,
            "ZF00",
            "Export/Hazmat Crate Surcharge",
            d("320.00"),
            "EUR",
            d("320.00"),
            Currency::EUR,
        ),
        PricingConditionLine::new(
            50,
            1,
            "HD00",
            "Header Freight Apportioned",
            d("680.00"),
            "EUR",
            d("680.00"),
            Currency::EUR,
        ),
        PricingConditionLine::new(
            60,
            1,
            "MWST",
            "Intra-EU / Export Tax (A0)",
            d("0.00"),
            "%",
            d("0.00"),
            Currency::EUR,
        ),
        // Statistical internal standard cost (KSTAT='X') — MUST NOT add to customer net total!
        PricingConditionLine::new(
            90,
            1,
            "VPRS",
            "Internal Standard Cost",
            d("11920.00"),
            "EUR",
            d("47680.00"),
            Currency::EUR,
        )
        .with_statistical(true),
        // Inactive VPRS duplicate with KINAK='X' — MUST NOT add to VPRS!
        PricingConditionLine::new(
            90,
            2,
            "VPRS",
            "Inactive Cost Snapshot",
            d("10000.00"),
            "EUR",
            d("40000.00"),
            Currency::EUR,
        )
        .with_statistical(true)
        .with_inactive_reason("X"),
    ];

    let wf = PricingWaterfall::evaluate("1000842110", "000010", Currency::EUR, lines)
        .expect("waterfall evaluation succeeds");

    assert_eq!(wf.gross_list_value, d("74000.00"));
    assert_eq!(wf.discounts_and_rebates, d("-6240.00"));
    assert_eq!(wf.freight_and_surcharges, d("1000.00"));
    assert_eq!(wf.net_merchandise_value, d("67760.00"));
    assert_eq!(wf.customer_net_value, d("68760.00"));
    assert_eq!(wf.tax_amount, d("0.00"));
    assert_eq!(wf.gross_total, d("68760.00"));
    assert_eq!(wf.statistical_cost_vprs, d("47680.00"));
    assert_eq!(wf.contribution_margin_amount, d("21080.00"));
    assert_eq!(wf.contribution_margin_pct, Some(d("30.66")));
    assert_eq!(wf.active_line_count, 6);
    assert_eq!(wf.inactive_line_count, 2);
    assert_eq!(wf.statistical_line_count, 1);

    // JSON round-trip preserves exact fixed-point totals.
    let encoded = serde_json::to_string(&wf).unwrap();
    let decoded: PricingWaterfall = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, wf);
}

#[test]
fn h6_07_credit_hold_assessment_partial_ship_and_non_destructive_sandbox_release() {
    let mut line_blocks = BTreeMap::new();
    line_blocks.insert("000020".to_string(), "Z2".to_string());

    let hold = CreditHoldAssessment::evaluate(
        "0000501422",
        "0000104200",
        "2000",
        Currency::EUR,
        d("300000.00"),
        d("210000.00"),
        d("108400.00"),
        CreditStatus::from_sap_cmgst("B"),
        None,
        line_blocks,
        Some("02".to_string()),
    );

    assert!(hold.credit_blocked);
    assert_eq!(hold.cmgst, CreditStatus::Blocked);
    assert_eq!(hold.total_exposure, d("318400.00"));
    assert_eq!(hold.over_limit_amount, d("18400.00"));
    assert_eq!(hold.utilization_pct, Some(d("106.13")));
    assert_eq!(
        hold.line_delivery_blocks.get("000020").map(String::as_str),
        Some("Z2")
    );
    assert_eq!(hold.header_billing_block.as_deref(), Some("02"));
    assert!(!hold.delivery_eligible);
    assert!(!hold.billing_eligible);

    // Non-destructive sandbox release simulation leaves original assessment untouched.
    let sim = hold.simulate_credit_release("elena.rostova", "Sandbox ATP preview");
    assert!(sim.sandbox_only);
    assert_eq!(sim.before_cmgst, CreditStatus::Blocked);
    assert_eq!(sim.after_cmgst, CreditStatus::Released);
    assert!(!sim.before_delivery_eligible);
    assert!(sim.after_delivery_eligible);
    assert_eq!(sim.over_limit_waived, d("18400.00"));
    assert!(!sim.assessment_after.credit_blocked);
    assert_eq!(sim.remaining_blocks.len(), 2);
    assert!(
        sim.remaining_blocks
            .iter()
            .any(|b| b.contains("000020") && b.contains("Z2"))
    );
    assert!(sim.remaining_blocks.iter().any(|b| b.contains("FAKSK=02")));

    // Original hold remains unchanged.
    assert!(hold.credit_blocked);
    assert_eq!(hold.cmgst, CreditStatus::Blocked);

    // Schedule lines (VBEP) for SO 0000501422 / 000010: 4 EA ordered, 2 EA shipped, 2 EA open,
    // plus partial confirmation/backorder split check.
    let sched_lines = vec![
        ScheduleLine {
            sales_order_id: "0000501422".into(),
            item_no: "000010".into(),
            etenr: "0001".into(),
            edatu: date(2026, 6, 10),
            wmeng: d("4"),
            bmeng: d("3"),
            shipped_qty: d("2"),
            delivery_block: None,
        },
        ScheduleLine {
            sales_order_id: "0000501422".into(),
            item_no: "000010".into(),
            etenr: "0002".into(),
            edatu: date(2026, 6, 25),
            wmeng: d("0"),
            bmeng: d("0"),
            shipped_qty: d("0"),
            delivery_block: None,
        },
    ];
    assert_eq!(sched_lines[0].backordered_qty(), d("1"));
    assert_eq!(sched_lines[0].open_to_ship_qty(), d("2"));
    assert_eq!(sched_lines[0].confirmed_open_qty(), d("1"));
    assert!(sched_lines[0].is_backordered());

    let summary = summarize_schedule_lines(&sched_lines);
    assert_eq!(summary.total_ordered_qty, d("4"));
    assert_eq!(summary.total_confirmed_qty, d("3"));
    assert_eq!(summary.total_backordered_qty, d("1"));
    assert_eq!(summary.total_shipped_qty, d("2"));
    assert_eq!(summary.total_open_qty, d("2"));
    assert!(summary.has_backorder);
    assert_eq!(summary.earliest_delivery_date, Some(date(2026, 6, 10)));
    assert_eq!(summary.latest_delivery_date, Some(date(2026, 6, 25)));
}

#[test]
fn h6_08_four_party_vbpa_partner_split_kmat_cuobj_and_six_hop_vbfa_flow() {
    // 4-party VBPA split for SO 0000501887 (Chevron Gulf Offshore)
    let split = PartnerSplit::from_partners(vec![
        PartnerParty {
            role: PartnerRole::from_sap_code("AG"),
            partner_id: "0000108100".into(),
            name: "Chevron Gulf Offshore Inc.".into(),
            city: "Houston, TX".into(),
            country: "US".into(),
            tax_jurisdiction: Some("US-TX".into()),
            incoterms: None,
            ar_reconciliation_account: None,
        },
        PartnerParty {
            role: PartnerRole::from_sap_code("WE"),
            partner_id: "0000108104".into(),
            name: "Stavanger Marine Yard AS".into(),
            city: "Stavanger".into(),
            country: "NO".into(),
            tax_jurisdiction: Some("NO-EXPORT".into()),
            incoterms: Some("DAP Stavanger".into()),
            ar_reconciliation_account: None,
        },
        PartnerParty {
            role: PartnerRole::from_sap_code("RE"),
            partner_id: "0000108109".into(),
            name: "Chevron Europe Shared Services Ltd".into(),
            city: "London".into(),
            country: "GB".into(),
            tax_jurisdiction: None,
            incoterms: None,
            ar_reconciliation_account: None,
        },
        PartnerParty {
            role: PartnerRole::from_sap_code("RG"),
            partner_id: "0000108112".into(),
            name: "Chevron Treasury B.V.".into(),
            city: "Rotterdam".into(),
            country: "NL".into(),
            tax_jurisdiction: None,
            incoterms: None,
            ar_reconciliation_account: Some("1200".into()),
        },
    ])
    .expect("valid 4-party split");

    assert!(split.is_four_party_split());
    assert_eq!(split.sold_to.partner_id, "0000108100");
    assert_eq!(split.shipping_destination().partner_id, "0000108104");
    assert_eq!(split.tax_determination_party().country, "NO");
    assert_eq!(split.invoice_recipient().partner_id, "0000108109");
    assert_eq!(split.ar_owner().partner_id, "0000108112");
    assert!(split.is_export_shipment("US"));
    let prov = split.provenance_summary();
    assert_eq!(prov.distinct_party_count, 4);
    assert_eq!(prov.incoterms.as_deref(), Some("DAP Stavanger"));

    // Variant configuration instance (CUOBJ 000000000000948120) + VA00 surcharges
    let cfg = VariantConfigInstance::build(
        "000000000000948120",
        "BK-ACT-SERVO-KMAT",
        Some("0000501887".into()),
        Some("000010".into()),
        d("2"),
        Currency::USD,
        vec![
            VariantCharacteristicValue {
                atnam: "TORQUE_NM".into(),
                description: "Output Torque".into(),
                value: "4500".into(),
                unit: Some("Nm".into()),
                variant_key: None,
            },
            VariantCharacteristicValue {
                atnam: "ATEX_ZONE".into(),
                description: "ATEX Hazardous Area".into(),
                value: "ZONE1".into(),
                unit: None,
                variant_key: Some("ATEX_ZONE1".into()),
            },
            VariantCharacteristicValue {
                atnam: "FLANGE_STD".into(),
                description: "Mounting Flange".into(),
                value: "ISO5211_F16".into(),
                unit: None,
                variant_key: None,
            },
            VariantCharacteristicValue {
                atnam: "COATING".into(),
                description: "Offshore Protective Coating".into(),
                value: "NORSOK_M501".into(),
                unit: None,
                variant_key: Some("NORSOK_M501".into()),
            },
        ],
        vec![
            VariantSurchargeLine::new(
                "ATEX_ZONE1",
                Money::new(d("4200.00"), Currency::USD),
                d("2"),
            ),
            VariantSurchargeLine::new(
                "NORSOK_M501",
                Money::new(d("1650.00"), Currency::USD),
                d("2"),
            ),
        ],
        Some("XV-4401A/B".into()),
    )
    .expect("valid variant config");

    assert_eq!(cfg.characteristic("ATEX_ZONE"), Some("ZONE1"));
    assert_eq!(cfg.characteristic("COATING"), Some("NORSOK_M501"));
    assert_eq!(cfg.zz_tag_no.as_deref(), Some("XV-4401A/B"));
    assert_eq!(cfg.total_unit_surcharge.amount, d("5850.00"));
    assert_eq!(cfg.total_extended_surcharge.amount, d("11700.00"));

    // 6-hop VBFA Document Flow: Contract -> SO -> Delivery -> PGI -> Invoice -> AR Doc
    let nodes = vec![
        DocumentFlowNode::new("1400008812", "+", "AR Accounting Doc (Payer 0000108112)"),
        DocumentFlowNode::new("9000041920", "M", "Billing Invoice"),
        DocumentFlowNode::new("40000112", "G", "Value Contract"),
        DocumentFlowNode::new("4900081204", "R", "PGI 601 E (MTO Stock)"),
        DocumentFlowNode::new("0080019410", "J", "Outbound Delivery (1 EA Partial)"),
        DocumentFlowNode::new("0000501887", "C", "Sales Order"),
    ];
    let edges = vec![
        DocumentFlowEdge {
            preceding_doc: "40000112".into(),
            preceding_item: Some("000010".into()),
            subsequent_doc: "0000501887".into(),
            subsequent_item: Some("000010".into()),
            subsequent_vbtyp: "C".into(),
            ref_qty: Some(d("2")),
            ref_value: None,
        },
        DocumentFlowEdge {
            preceding_doc: "0000501887".into(),
            preceding_item: Some("000010".into()),
            subsequent_doc: "0080019410".into(),
            subsequent_item: Some("000010".into()),
            subsequent_vbtyp: "J".into(),
            ref_qty: Some(d("1")),
            ref_value: None,
        },
        DocumentFlowEdge {
            preceding_doc: "0080019410".into(),
            preceding_item: Some("000010".into()),
            subsequent_doc: "4900081204".into(),
            subsequent_item: Some("0001".into()),
            subsequent_vbtyp: "R".into(),
            ref_qty: Some(d("1")),
            ref_value: None,
        },
        DocumentFlowEdge {
            preceding_doc: "0080019410".into(),
            preceding_item: Some("000010".into()),
            subsequent_doc: "9000041920".into(),
            subsequent_item: Some("000010".into()),
            subsequent_vbtyp: "M".into(),
            ref_qty: Some(d("1")),
            ref_value: None,
        },
        DocumentFlowEdge {
            preceding_doc: "9000041920".into(),
            preceding_item: None,
            subsequent_doc: "1400008812".into(),
            subsequent_item: None,
            subsequent_vbtyp: "+".into(),
            ref_qty: None,
            ref_value: None,
        },
    ];

    let graph = DocumentFlowGraph::build("40000112", nodes, edges).expect("ordered flow graph");
    assert_eq!(graph.hop_count(), 6);
    assert_eq!(
        graph.ordered_doc_ids(),
        vec![
            "40000112",
            "0000501887",
            "0080019410",
            "4900081204",
            "9000041920",
            "1400008812"
        ]
    );
    assert_eq!(graph.nodes[0].category, DocumentFlowCategory::Contract);
    assert_eq!(
        graph.nodes[5].category,
        DocumentFlowCategory::AccountingDocument
    );
    assert_eq!(graph.shipped_qty_for_item("0000501887", "000010"), d("1"));
}

#[test]
fn h6_09_return_order_zero_mrp_demand_customer_returns_abgru_and_zrsk_dispute() {
    let dispute = CreditMemoDispute::evaluate(
        "0000700109",
        "CR",
        Some("08".into()),
        Money::new(d("22400.00"), Currency::EUR),
        Money::new(d("18500.00"), Currency::EUR),
        "ZRSK",
        Some(d("15")),
        true,
        Some("9000042105".into()),
    )
    .expect("credit memo dispute");

    assert_eq!(dispute.disputed_delta.amount, d("3900.00"));
    assert_eq!(dispute.billing_block.as_deref(), Some("08"));

    let disp = ReturnOrderDisposition::evaluate(
        "0000600311",
        "RE",
        Some("9000040991".into()),
        Currency::EUR,
        vec![
            ReturnOrderLine {
                item_no: "000010".into(),
                part_id: "BK-VLV-400".into(),
                item_category: "REN".into(),
                qty: d("1"),
                net_value: Money::new(d("18500.00"), Currency::EUR),
                rejection_reason: None,
                movement_type: Some("651".into()),
                return_delivery_id: Some("0084001102".into()),
            },
            ReturnOrderLine {
                item_no: "000020".into(),
                part_id: "BK-ACT-SEAL-KIT".into(),
                item_category: "REN".into(),
                qty: d("1"),
                net_value: Money::new(d("3900.00"), Currency::EUR),
                rejection_reason: Some("04".into()),
                movement_type: None,
                return_delivery_id: None,
            },
        ],
        Some(dispute),
    )
    .expect("return order disposition");

    assert!(disp.is_return_order);
    assert_eq!(disp.outbound_mrp_demand_qty, Decimal::ZERO);
    assert_eq!(disp.target_stock_bucket, StockBucket::CustomerReturns);
    assert!(!disp.is_atp_available);
    assert_eq!(disp.returned_stock_qty, d("1"));
    assert_eq!(disp.active_lines.len(), 1);
    assert_eq!(disp.rejected_lines.len(), 1);
    assert_eq!(disp.rejected_lines[0].item_no, "000020");
    assert_eq!(disp.open_backlog_value.amount, d("0.00"));
    assert_eq!(disp.excluded_rejected_value.amount, d("3900.00"));
    assert_eq!(
        disp.credit_memo_dispute.as_ref().unwrap().disputed_delta.amount,
        d("3900.00")
    );

    // Regular Sales Order (AUART='OR') with an ABGRU-rejected line excludes ONLY the rejected line.
    let standard = ReturnOrderDisposition::evaluate(
        "0000501999",
        "OR",
        None,
        Currency::EUR,
        vec![
            ReturnOrderLine {
                item_no: "000010".into(),
                part_id: "BK-VLV-400".into(),
                item_category: "TAN".into(),
                qty: d("2"),
                net_value: Money::new(d("37000.00"), Currency::EUR),
                rejection_reason: None,
                movement_type: None,
                return_delivery_id: None,
            },
            ReturnOrderLine {
                item_no: "000020".into(),
                part_id: "BK-ACT-SEAL-KIT".into(),
                item_category: "TAN".into(),
                qty: d("3"),
                net_value: Money::new(d("1200.00"), Currency::EUR),
                rejection_reason: Some("04".into()),
                movement_type: None,
                return_delivery_id: None,
            },
        ],
        None,
    )
    .expect("standard order disposition");

    assert!(!standard.is_return_order);
    assert_eq!(standard.outbound_mrp_demand_qty, d("2"));
    assert_eq!(standard.open_backlog_value.amount, d("37000.00"));
    assert_eq!(standard.excluded_rejected_value.amount, d("1200.00"));
}
