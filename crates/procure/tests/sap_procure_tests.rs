use bomcad_erp_core::{Currency, Money, PartId, PlantId, Unit, VendorId};
use bomcad_procure::sap_extensions::{
    EkbeEventKind, EkbeHistoryRow, QmInspectionHold, SourceListCheckOutcome, SourceListRule,
    SubcontractMovement, UsageDecisionCode, check_source_list_vendor,
    ensure_vendor_not_blocked_by_eord, reconcile_ekbe_history, reconcile_qm_holds_against_insme,
    reconcile_subcon_541_543, scale_sap_currency_amount, select_eord_source,
};
use bomcad_procure::sourcing::{
    PriceBreak, PurchasingInfoRecord, Vendor, best_source_for_with_eord,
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
fn h6_13_reconcile_ekbe_history_jpy_tcurx_scaling_and_gr_ir_imbalance() {
    // PO 4500088104 (BK-JP Plant 3010, JPY): 100 EA BK-BALLSCREW-32 @ raw 125.00 × TCURX(JPY,0)=100 -> ¥12,500/ea
    let unit_price = scale_sap_currency_amount(d("125.00"), Currency::JPY, Some(0));
    assert_eq!(unit_price.amount, d("12500"));
    assert_eq!(unit_price.currency, Currency::JPY);

    // Raw HANA EKBE amounts stored ÷100 with TCURX.CURRDEC=0:
    //   101 MatDoc 5000112201: +60 EA, raw 7500.00 -> ¥750,000
    //   122 MatDoc 5000112244: -10 EA return to vendor, raw 1250.00 -> -¥125,000
    //   IR  InvDoc 5105609901:  60 EA invoiced, raw 7500.00 -> ¥750,000
    let rows = vec![
        EkbeHistoryRow {
            po_number: "4500088104".into(),
            po_line: "00010".into(),
            doc_number: "5000112201".into(),
            doc_year: 2026,
            doc_item: "0001".into(),
            vgabe: "1".into(),
            bwart: Some("101".into()),
            shkzg: "S".into(),
            posting_date: date(2026, 6, 4),
            qty: d("60"),
            doc_amount: Some(d("7500.00")),
            doc_currency: Some(Currency::JPY),
            doc_tcurx_currdec: Some(0),
            local_amount: None,
            local_currency: None,
            local_tcurx_currdec: None,
        },
        EkbeHistoryRow {
            po_number: "4500088104".into(),
            po_line: "00010".into(),
            doc_number: "5000112244".into(),
            doc_year: 2026,
            doc_item: "0001".into(),
            vgabe: "1".into(),
            bwart: Some("122".into()),
            shkzg: "H".into(),
            posting_date: date(2026, 6, 6),
            qty: d("10"),
            doc_amount: Some(d("1250.00")),
            doc_currency: Some(Currency::JPY),
            doc_tcurx_currdec: Some(0),
            local_amount: None,
            local_currency: None,
            local_tcurx_currdec: None,
        },
        EkbeHistoryRow {
            po_number: "4500088104".into(),
            po_line: "00010".into(),
            doc_number: "5105609901".into(),
            doc_year: 2026,
            doc_item: "0001".into(),
            vgabe: "2".into(),
            bwart: None,
            shkzg: "S".into(),
            posting_date: date(2026, 6, 8),
            qty: d("60"),
            doc_amount: Some(d("7500.00")),
            doc_currency: Some(Currency::JPY),
            doc_tcurx_currdec: Some(0),
            local_amount: None,
            local_currency: None,
            local_tcurx_currdec: None,
        },
    ];

    let state = reconcile_ekbe_history("4500088104", "00010", d("100"), unit_price, &rows)
        .expect("EKBE reconciliation");

    assert_eq!(state.ordered_qty, d("100"));
    assert_eq!(state.ordered_value.amount, d("1250000"));
    assert_eq!(state.gross_received_qty, d("60"));
    assert_eq!(state.returned_qty, d("10"));
    assert_eq!(state.net_received_qty, d("50"));
    assert_eq!(state.net_received_value.amount, d("625000"));
    assert_eq!(state.open_gr_qty, d("50"));
    assert_eq!(state.invoiced_qty, d("60"));
    assert_eq!(state.invoiced_value.amount, d("750000"));
    assert_eq!(state.gr_ir_imbalance_qty, d("10"));
    assert_eq!(state.gr_ir_imbalance_value.amount, d("125000"));
    assert_eq!(state.gr_ir_imbalance_value.currency, Currency::JPY);
    assert!(state.is_over_billed);
    assert!(state.has_gr_ir_imbalance);
    assert_eq!(state.timeline.len(), 3);
    assert_eq!(state.timeline[0].kind, EkbeEventKind::GoodsReceipt101);
    assert_eq!(state.timeline[1].kind, EkbeEventKind::ReturnToVendor122);
    assert_eq!(state.timeline[1].signed_qty, d("-10"));
    assert_eq!(state.timeline[1].signed_amount.amount, d("-125000"));
    assert_eq!(state.timeline[2].kind, EkbeEventKind::InvoiceReceipt);
}

#[test]
fn h6_13_subcontract_541_543_reconciliation_against_mslb_and_gl_1315() {
    // Subcontract PO 4500088299 (VEND-JP-COAT, Plant 3010):
    //   22 EA issued via 541, 20 EA finished received (1:1 BOM), 21 EA consumed via 543 (+1 scrap variance)
    //   Remaining MSLB for PO = 1 EA @ ¥45,000 -> GL 1315 = ¥45,000 -> 0 variance!
    let movements = vec![
        SubcontractMovement {
            doc_number: "4900090101".into(),
            posting_date: date(2026, 6, 2),
            bwart: "541".into(),
            qty: d("22"),
        },
        SubcontractMovement {
            doc_number: "4900090188".into(),
            posting_date: date(2026, 6, 11),
            bwart: "543".into(),
            qty: d("21"),
        },
    ];

    let recon = reconcile_subcon_541_543(
        "4500088299",
        "VEND-JP-COAT",
        "3010",
        "BK-VALVE-BODY-TIN",
        "BK-VALVE-BODY-316",
        d("20"),
        d("1"),
        &movements,
        d("1"),
        Money::new(d("45000"), Currency::JPY),
        Money::new(d("45000"), Currency::JPY),
    )
    .expect("subcontract reconciliation");

    assert_eq!(recon.issued_541_qty, d("22"));
    assert_eq!(recon.consumed_543_qty, d("21"));
    assert_eq!(recon.reported_scrap_qty, Decimal::ZERO);
    assert_eq!(recon.expected_bom_consumption_qty, d("20"));
    assert_eq!(recon.scrap_variance_qty, d("1"));
    assert_eq!(recon.remaining_mslb_qty, d("1"));
    assert_eq!(recon.mslb_qty_variance, Decimal::ZERO);
    assert_eq!(recon.expected_gl_1315_value.amount, d("45000"));
    assert_eq!(recon.gl_1315_variance.amount, Decimal::ZERO);
    assert!(recon.is_reconciled);

    // Explicit reported scrap (551) subtracts from remaining MSLB as well.
    let mut with_scrap = movements;
    with_scrap.push(SubcontractMovement {
        doc_number: "4900090199".into(),
        posting_date: date(2026, 6, 12),
        bwart: "551".into(),
        qty: d("1"),
    });
    let recon2 = reconcile_subcon_541_543(
        "4500088299",
        "VEND-JP-COAT",
        "3010",
        "BK-VALVE-BODY-TIN",
        "BK-VALVE-BODY-316",
        d("20"),
        d("1"),
        &with_scrap,
        Decimal::ZERO,
        Money::new(d("45000"), Currency::JPY),
        Money::new(Decimal::ZERO, Currency::JPY),
    )
    .expect("subcontract reconciliation with scrap");
    assert_eq!(recon2.remaining_mslb_qty, Decimal::ZERO);
    assert_eq!(recon2.reported_scrap_qty, d("1"));
    assert_eq!(recon2.scrap_variance_qty, d("2"));
    assert!(recon2.is_reconciled);
}

#[test]
fn h6_10_qm_inspection_hold_qals_qave_reconciles_to_insme() {
    let hold = QmInspectionHold {
        inspection_lot_id: "01000049210".into(),
        part_id: PartId::from("BK-VALVE-BODY-316"),
        plant: PlantId::from("1010"),
        storage_location: "1001".into(),
        batch_id: None,
        po_number: Some("4500088001".into()),
        vendor_id: Some(VendorId::from("VEND-US-CAST")),
        lot_qty: d("12"),
        insme_stock_qty: d("12"),
        usage_decision: UsageDecisionCode::from_sap_vcode(None),
        decision_date: None,
        created_on: date(2026, 6, 11),
    };

    assert!(hold.is_active_hold());
    assert!(!hold.is_available_for_atp());
    assert_eq!(hold.insme_reconciliation_delta(), Decimal::ZERO);

    let recon = reconcile_qm_holds_against_insme(&[hold], d("12"));
    assert_eq!(recon.open_lot_count, 1);
    assert_eq!(recon.total_open_lot_qty, d("12"));
    assert_eq!(recon.delta_qty, Decimal::ZERO);
    assert!(recon.is_reconciled);
}

#[test]
fn h6_13_eord_source_list_blocks_notkz_and_routes_to_fixed_feskz_vendor() {
    let as_of = date(2026, 6, 15);
    let part = PartId::from("BK-BALLSCREW-32");
    let plant = PlantId::from("3010");
    let thk = VendorId::from("VEND-JP-THK");
    let rexroth = VendorId::from("VEND-DE-REXROTH");

    let rules = vec![
        SourceListRule {
            part_id: part.clone(),
            plant: plant.clone(),
            vendor_id: thk.clone(),
            valid_from: Some(date(2026, 6, 10)),
            valid_to: Some(date(9999, 12, 31)),
            is_fixed: false,
            is_blocked: true,
            reason: Some("Ballscrew quality recall 2026-06-10".into()),
        },
        SourceListRule {
            part_id: part.clone(),
            plant: plant.clone(),
            vendor_id: rexroth.clone(),
            valid_from: Some(date(2026, 1, 1)),
            valid_to: Some(date(9999, 12, 31)),
            is_fixed: true,
            is_blocked: false,
            reason: None,
        },
    ];

    // Direct check blocks VEND-JP-THK (NOTKZ='X') and allows VEND-DE-REXROTH (FESKZ='X')
    assert!(check_source_list_vendor(&rules, &part, &plant, &thk, as_of).is_blocked());
    assert!(ensure_vendor_not_blocked_by_eord(&rules, &part, &plant, &thk, as_of).is_err());
    assert_eq!(
        check_source_list_vendor(&rules, &part, &plant, &rexroth, as_of),
        SourceListCheckOutcome::Allowed { is_fixed: true }
    );
    assert!(ensure_vendor_not_blocked_by_eord(&rules, &part, &plant, &rexroth, as_of).is_ok());
    assert_eq!(
        select_eord_source(&rules, &part, &plant, as_of).unwrap(),
        Some(rexroth.clone())
    );

    // Even when blocked VEND-JP-THK has a cheaper PIR price, best_source_for_with_eord
    // MUST skip VEND-JP-THK and select VEND-DE-REXROTH!
    let vendors = vec![
        Vendor {
            id: thk.clone(),
            name: "THK Precision Japan".into(),
            country: "JP".into(),
            tax_id: None,
            default_currency: Currency::JPY,
            payment_terms: "NET30".into(),
            preferred_rank: 1,
            active: true,
            email: None,
            notes: None,
        },
        Vendor {
            id: rexroth.clone(),
            name: "Bosch Rexroth AG".into(),
            country: "DE".into(),
            tax_id: None,
            default_currency: Currency::JPY,
            payment_terms: "NET30".into(),
            preferred_rank: 2,
            active: true,
            email: None,
            notes: None,
        },
    ];
    let pirs = vec![
        PurchasingInfoRecord {
            id: "PIR-THK".into(),
            vendor_id: thk,
            part_id: part.clone(),
            vendor_part_number: None,
            unit: Unit::Ea,
            currency: Currency::JPY,
            price_breaks: vec![PriceBreak {
                min_qty: d("1"),
                unit_price: d("12500"),
            }],
            pack_size: d("1"),
            moq: d("1"),
            lead_days: 7,
            preferred_rank: 1,
            country: "JP".into(),
            tax_id: None,
            valid_from: None,
            valid_to: None,
            active: true,
        },
        PurchasingInfoRecord {
            id: "PIR-REXROTH".into(),
            vendor_id: rexroth.clone(),
            part_id: part.clone(),
            vendor_part_number: None,
            unit: Unit::Ea,
            currency: Currency::JPY,
            price_breaks: vec![PriceBreak {
                min_qty: d("1"),
                unit_price: d("14200"),
            }],
            pack_size: d("1"),
            moq: d("1"),
            lead_days: 10,
            preferred_rank: 2,
            country: "DE".into(),
            tax_id: None,
            valid_from: None,
            valid_to: None,
            active: true,
        },
    ];

    let chosen = best_source_for_with_eord(
        &vendors,
        &pirs,
        &rules,
        &part,
        &plant,
        d("50"),
        Some(Currency::JPY),
        None,
        as_of,
    )
    .expect("EORD-filtered sourcing succeeds");
    assert_eq!(chosen.vendor_id, rexroth);
    assert_eq!(chosen.extended_cost.amount, d("710000"));
}
