use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use quick_xml::Reader;
use quick_xml::events::Event;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use tower::ServiceExt;

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, ErpOrigin, InMemoryEventStore, InvoiceKind, LotId,
    PartId, PartyTaxInfo, PlantId, SerialNo, TaxInvoice, TaxInvoiceLine, Unit, VendorId, WbsId,
};
use bomcad_procure::{
    GoodsReceiptLineInput, GoodsReceiptRequest, MatchTolerance, PoLine, PurchaseOrder,
    ThreeWayMatchResult, three_way_match,
};
use bomcad_sales::{SalesOrder, SalesOrderLine};
use bomcad_sap_bridge::{
    EkkoRow, EkpoRow, MaraRow, MarcRow, Mb51Row, S4Extract, StkoRow, StpoRow, VbakRow, VbapRow,
};
use bomcad_wire::{
    AckStatusCode, AsnCarrierPackaging, AsnCarrierRouting, AsnItem, AsnOrder, AsnPack, AsnShipment,
    Bommat04Idoc, E1Maktm, E1Maram, E1Marcm, Edi810, Edi850, Edi855, Edi855AckDetail, Edi855Line,
    Edi856, EdiDc40, GsGroup, Invoic02Idoc, Matmas05Idoc, ODATA_VERSION_HEADER, ODataDataset,
    ODataQuery, Orders05Idoc, PoImportDefaults, SapIdoc, SoImportDefaults, StTransaction, WireError,
    X12CarrierDetail, X12DateTimeRef, X12Delimiters, X12EnvelopeConfig, X12Interchange, X12Party,
    X12Reference, dispatch_live_odata, tax_invoice_to_vendor_invoice,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn dec(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal")
}

fn sample_party(name: &str, tax_id: &str, country: &str, city: &str, state: &str) -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: name.to_string(),
        tax_id: tax_id.to_string(),
        country_iso2: country.to_string(),
        postal_code: "78701".to_string(),
        state: state.to_string(),
        city: city.to_string(),
        street: "500 Industrial Way".to_string(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

// ============================================================================
// 1. ANSI X12 EDI Tests (850, 855, 856, 810 + Envelope Integrity)
// ============================================================================

#[test]
fn x12_850_roundtrip_bidirectional_purchase_order() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("buyer-1");

    let original_po = PurchaseOrder::draft(
        "PO-2026-8501",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-NORDSTROM"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        Some("RFQ-2026-09".to_string()),
        vec![
            PoLine {
                line_no: 1,
                part_id: PartId::new("VT-IGBT-650V"),
                description: "650V Silicon Carbide IGBT Module".to_string(),
                ordered_qty: dec("40"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("185.50"),
                weight_kg_per_unit: None,
                wbs_id: Some(WbsId::new("WBS-EV-400")),
                expected_delivery: Some(d(2026, 5, 15)),
            },
            PoLine {
                line_no: 2,
                part_id: PartId::new("CU-BUSBAR-10MM"),
                description: "Electrolytic Copper Busbar Stock".to_string(),
                ordered_qty: dec("125.5"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Kg,
                unit_price: dec("14.20"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2026, 5, 20)),
            },
        ],
        &admin,
        &store,
        "test-writer",
    )
    .expect("draft PO");

    let mut edi850 = Edi850::from_purchase_order(&original_po);
    // Attach physical street/city/state/postal on Ship-To to exercise N1/N3/N4 loop.
    if let Some(st) = edi850.parties.iter_mut().find(|p| p.role == "ST") {
        st.street = Some("900 Assembly Pkwy".to_string());
        st.city = Some("Austin".to_string());
        st.state = Some("TX".to_string());
        st.postal_code = Some("78702".to_string());
        st.country_iso2 = Some("US".to_string());
    }

    // Exercise default delimiters AND verify ISA is strictly 106 characters.
    let cfg = X12EnvelopeConfig::default();
    let wire = edi850.serialize(&cfg).expect("serialize 850");
    let first_line = wire.lines().next().expect("ISA line");
    assert_eq!(first_line.len(), 106, "ISA must be strictly 106 chars");
    assert!(wire.contains("BEG*00*NE*PO-2026-8501*"));
    assert!(wire.contains("CUR*BY*USD~"));
    assert!(wire.contains("N3*900 Assembly Pkwy~"));
    assert!(wire.contains("N4*Austin*TX*78702*US~"));
    assert!(wire.contains("PO1*1*40*EA*185.5*PE*BP*VT-IGBT-650V~"));
    assert!(wire.contains("PID*F****650V Silicon Carbide IGBT Module~"));
    assert!(wire.contains("CTT*2*165.5~"));

    let (interchange, parsed_docs) = Edi850::parse(&wire).expect("parse 850");
    assert_eq!(interchange.isa.sender_id, "BOMCADERP");
    assert_eq!(parsed_docs.len(), 1);
    assert_eq!(parsed_docs[0], edi850);

    // Import parsed 850 back into a live BOMCAD PurchaseOrder in a fresh EventStore.
    let store2 = InMemoryEventStore::new();
    let imported_po = parsed_docs[0]
        .to_purchase_order(
            &PoImportDefaults {
                company: CompanyCode::new("FALLBACK"),
                plant: PlantId::new("FALLBACK"),
                vendor_id: VendorId::new("FALLBACK"),
                functional_currency: Currency::USD,
                fx_rate_to_functional: Decimal::ONE,
            },
            &admin,
            &store2,
            "edi-import",
        )
        .expect("import PO from 850");

    assert_eq!(imported_po.id, original_po.id);
    assert_eq!(imported_po.company, original_po.company);
    assert_eq!(imported_po.plant, original_po.plant);
    assert_eq!(imported_po.vendor_id, original_po.vendor_id);
    assert_eq!(imported_po.rfq_id, original_po.rfq_id);
    assert_eq!(imported_po.currency, original_po.currency);
    assert_eq!(imported_po.lines, original_po.lines);

    // Also prove automatic delimiter extraction from ISA with non-standard delimiters (`|`, `>`, `!`).
    let custom_cfg = X12EnvelopeConfig {
        delimiters: X12Delimiters {
            element: '|',
            component: '>',
            repetition: '^',
            segment: '!',
            line_breaks: false,
        },
        ..Default::default()
    };
    let custom_wire = edi850.serialize(&custom_cfg).expect("serialize custom 850");
    assert_eq!(&custom_wire[..4], "ISA|");
    assert_eq!(&custom_wire[104..106], ">!");
    let (custom_ic, custom_docs) = Edi850::parse(&custom_wire).expect("parse custom 850");
    assert_eq!(custom_ic.isa.delimiters.element, '|');
    assert_eq!(custom_ic.isa.delimiters.segment, '!');
    assert_eq!(custom_ic.isa.delimiters.component, '>');
    assert_eq!(custom_docs[0], edi850);
}

#[test]
fn x12_855_roundtrip_all_ack_statuses() {
    let ack = Edi855 {
        purpose_code: "00".to_string(),
        ack_type: "AC".to_string(),
        po_number: "PO-2026-8501".to_string(),
        po_date: d(2026, 4, 10),
        vendor_order_number: Some("VSO-99412".to_string()),
        ack_date: Some(d(2026, 4, 11)),
        currency: Some(Currency::USD),
        references: vec![X12Reference {
            qualifier: "VN".to_string(),
            value: "VEND-NORDSTROM".to_string(),
            description: None,
        }],
        parties: vec![X12Party {
            role: "SE".to_string(),
            name: "Nordstrom Power Electronics GmbH".to_string(),
            id_qualifier: Some("92".to_string()),
            id_code: Some("VEND-NORDSTROM".to_string()),
            street: None,
            street2: None,
            city: Some("Musterstadt".to_string()),
            state: None,
            postal_code: Some("40999".to_string()),
            country_iso2: Some("DE".to_string()),
        }],
        lines: vec![
            Edi855Line {
                line_no: 1,
                ordered_qty: dec("40"),
                unit: Unit::Ea,
                unit_price: dec("185.50"),
                part_id: PartId::new("VT-IGBT-650V"),
                description: Some("Accepted as ordered".to_string()),
                acks: vec![Edi855AckDetail {
                    status: AckStatusCode::ItemAccepted,
                    quantity: dec("40"),
                    unit: Unit::Ea,
                    date_qualifier: Some("068".to_string()),
                    scheduled_date: Some(d(2026, 5, 12)),
                    part_qualifier: Some("BP".to_string()),
                    part_id: Some(PartId::new("VT-IGBT-650V")),
                }],
            },
            Edi855Line {
                line_no: 2,
                ordered_qty: dec("100"),
                unit: Unit::Ea,
                unit_price: dec("12.00"),
                part_id: PartId::new("VT-CAP-DC"),
                description: Some("Quantity adjusted to pack multiple".to_string()),
                acks: vec![Edi855AckDetail {
                    status: AckStatusCode::ItemAcceptedChangesMade,
                    quantity: dec("120"),
                    unit: Unit::Ea,
                    date_qualifier: Some("068".to_string()),
                    scheduled_date: Some(d(2026, 5, 14)),
                    part_qualifier: None,
                    part_id: None,
                }],
            },
            Edi855Line {
                line_no: 3,
                ordered_qty: dec("15"),
                unit: Unit::Ea,
                unit_price: dec("450.00"),
                part_id: PartId::new("VT-OBSOLETE-REV1"),
                description: Some("Part discontinued".to_string()),
                acks: vec![Edi855AckDetail {
                    status: AckStatusCode::ItemRejected,
                    quantity: dec("0"),
                    unit: Unit::Ea,
                    date_qualifier: None,
                    scheduled_date: None,
                    part_qualifier: None,
                    part_id: None,
                }],
            },
            Edi855Line {
                line_no: 4,
                ordered_qty: dec("25"),
                unit: Unit::Kg,
                unit_price: dec("14.20"),
                part_id: PartId::new("CU-BUSBAR-10MM"),
                description: Some("Rescheduled due to mill lead time".to_string()),
                acks: vec![Edi855AckDetail {
                    status: AckStatusCode::ItemAcceptedDateRescheduled,
                    quantity: dec("25"),
                    unit: Unit::Kg,
                    date_qualifier: Some("017".to_string()),
                    scheduled_date: Some(d(2026, 6, 2)),
                    part_qualifier: None,
                    part_id: None,
                }],
            },
        ],
    };

    let wire = ack.serialize(&X12EnvelopeConfig::default()).expect("serialize 855");
    assert!(wire.contains("ACK*IA*40*EA*068*20260512"));
    assert!(wire.contains("ACK*IC*120*EA*068*20260514"));
    assert!(wire.contains("ACK*IR*0*EA~"));
    assert!(wire.contains("ACK*DR*25*KG*017*20260602~"));

    let (_, parsed) = Edi855::parse(&wire).expect("parse 855");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0], ack);
}

#[test]
fn x12_856_asn_sopi_hierarchy_roundtrip_and_parent_validation() {
    let asn = Edi856 {
        purpose_code: "00".to_string(),
        shipment_id: "ASN-2026-00441".to_string(),
        ship_notice_date: d(2026, 5, 11),
        ship_notice_time: "0945".to_string(),
        hierarchical_structure_code: "0001".to_string(),
        shipment: AsnShipment {
            packaging: vec![AsnCarrierPackaging {
                packaging_code: "PLT94".to_string(),
                lading_qty: 2,
                weight_qualifier: Some("G".to_string()),
                weight: Some(dec("318.5")),
                weight_unit: Some(Unit::Kg),
            }],
            routing: vec![AsnCarrierRouting {
                routing_seq_code: "B".to_string(),
                id_code_qualifier: "2".to_string(),
                carrier_scac: "FXFE".to_string(),
                transport_method: "M".to_string(),
                carrier_name: "FedEx Freight Priority".to_string(),
            }],
            references: vec![
                X12Reference {
                    qualifier: "BM".to_string(),
                    value: "BOL-884120".to_string(),
                    description: None,
                },
                X12Reference {
                    qualifier: "CN".to_string(),
                    value: "PRO-77190021".to_string(),
                    description: None,
                },
            ],
            dates: vec![
                X12DateTimeRef {
                    qualifier: "011".to_string(),
                    date: d(2026, 5, 11),
                },
                X12DateTimeRef {
                    qualifier: "017".to_string(),
                    date: d(2026, 5, 14),
                },
            ],
            parties: vec![
                X12Party {
                    role: "SF".to_string(),
                    name: "Nordstrom Power Hub".to_string(),
                    id_qualifier: Some("92".to_string()),
                    id_code: Some("WH-DE-02".to_string()),
                    street: Some("Werkstrasse 14".to_string()),
                    street2: None,
                    city: Some("Musterstadt".to_string()),
                    state: Some("NW".to_string()),
                    postal_code: Some("40999".to_string()),
                    country_iso2: Some("DE".to_string()),
                },
                X12Party {
                    role: "ST".to_string(),
                    name: "BOMCAD Plant US-01".to_string(),
                    id_qualifier: Some("92".to_string()),
                    id_code: Some("US-01".to_string()),
                    street: Some("900 Assembly Pkwy".to_string()),
                    street2: None,
                    city: Some("Austin".to_string()),
                    state: Some("TX".to_string()),
                    postal_code: Some("78702".to_string()),
                    country_iso2: Some("US".to_string()),
                },
            ],
            orders: vec![AsnOrder {
                po_number: "PO-2026-8501".to_string(),
                po_date: Some(d(2026, 4, 10)),
                references: vec![X12Reference {
                    qualifier: "IV".to_string(),
                    value: "INV-2026-8101".to_string(),
                    description: None,
                }],
                parties: vec![],
                packs: vec![
                    AsnPack {
                        sscc18: "00008123450000000018".to_string(),
                        extra_marks: vec![],
                        packaging: Some(AsnCarrierPackaging {
                            packaging_code: "CTN25".to_string(),
                            lading_qty: 1,
                            weight_qualifier: Some("G".to_string()),
                            weight: Some(dec("48.5")),
                            weight_unit: Some(Unit::Kg),
                        }),
                        items: vec![AsnItem {
                            line_no: 1,
                            part_id: PartId::new("VT-IGBT-650V"),
                            vendor_part_id: Some("SIE-IGBT-650-A".to_string()),
                            lot_id: Some(LotId::new("LOT-2026W19")),
                            serial_nos: vec![
                                SerialNo::new("SN-IGBT-0001"),
                                SerialNo::new("SN-IGBT-0002"),
                            ],
                            quantity_shipped: dec("2"),
                            unit: Unit::Ea,
                            quantity_ordered: Some(dec("40")),
                            description: Some("650V SiC IGBT Module".to_string()),
                        }],
                    },
                    AsnPack {
                        sscc18: "00008123450000000025".to_string(),
                        extra_marks: vec![],
                        packaging: None,
                        items: vec![AsnItem {
                            line_no: 2,
                            part_id: PartId::new("CU-BUSBAR-10MM"),
                            vendor_part_id: None,
                            lot_id: Some(LotId::new("LOT-CU-44")),
                            serial_nos: vec![],
                            quantity_shipped: dec("125.5"),
                            unit: Unit::Kg,
                            quantity_ordered: Some(dec("125.5")),
                            description: Some("Copper Busbar".to_string()),
                        }],
                    },
                ],
                direct_items: vec![],
            }],
        },
    };

    let wire = asn.serialize(&X12EnvelopeConfig::default()).expect("serialize 856");
    // Verify full 4-level HL hierarchy: 1(S) -> 2(O) -> 3(P) -> 4(I), and 5(P) -> 6(I), CTT*6.
    assert!(wire.contains("HL*1**S*1~"));
    assert!(wire.contains("HL*2*1*O*1~"));
    assert!(wire.contains("HL*3*2*P*1~"));
    assert!(wire.contains("MAN*GM*00008123450000000018~"));
    assert!(wire.contains("HL*4*3*I*0~"));
    assert!(wire.contains("HL*5*2*P*1~"));
    assert!(wire.contains("MAN*GM*00008123450000000025~"));
    assert!(wire.contains("HL*6*5*I*0~"));
    assert!(wire.contains("CTT*6~"));

    let (_, parsed) = Edi856::parse(&wire).expect("parse 856");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0], asn);
    assert_eq!(parsed[0].shipment.orders[0].packs.len(), 2);
    assert_eq!(
        parsed[0].shipment.orders[0].packs[0].items[0].serial_nos.len(),
        2
    );

    // Negative check: corrupt HL parent reference on Item HL (`HL*4*99*I*0~`) -> must fail!
    let bad_hl = wire.replace("HL*4*3*I*0~", "HL*4*99*I*0~");
    let err = Edi856::parse(&bad_hl).expect_err("broken HL parent must fail");
    assert!(matches!(err, WireError::X12Parse(_)));
}

#[test]
fn x12_810_invoice_roundtrip_to_canonical_tax_invoice_and_3way_match() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("ap-admin");

    // 1. Create, approve, and receive a real BOMCAD PurchaseOrder for 3-way matching.
    let mut po = PurchaseOrder::draft(
        "PO-2026-8100",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-ACME"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![
            PoLine {
                line_no: 1,
                part_id: PartId::new("VT-STATOR-400"),
                description: "400V Wound Stator Assembly".to_string(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("320.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2026, 5, 1)),
            },
            PoLine {
                line_no: 2,
                part_id: PartId::new("VT-ROTOR-PM"),
                description: "Permanent Magnet Rotor".to_string(),
                ordered_qty: dec("10"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("210.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2026, 5, 1)),
            },
        ],
        &admin,
        &store,
        "test",
    )
    .expect("draft PO");
    po.approve(&admin, &store, "test").expect("approve PO");
    po.receive_goods(
        GoodsReceiptRequest {
            gr_id: "GR-8100-1".to_string(),
            receipt_date: d(2026, 5, 2),
            delivery_note: Some("DN-441".to_string()),
            fx_rate_to_functional: None,
            lines: vec![
                GoodsReceiptLineInput {
                    po_line_no: 1,
                    quantity_received: dec("10"),
                    lot_id: None,
                    storage_location: Some("RAW".to_string()),
                },
                GoodsReceiptLineInput {
                    po_line_no: 2,
                    quantity_received: dec("10"),
                    lot_id: None,
                    storage_location: Some("RAW".to_string()),
                },
            ],
        },
        &admin,
        &store,
        "test",
    )
    .expect("receive goods");

    // 2. Build canonical TaxInvoice -> X12 810 -> wire -> parse -> canonical TaxInvoice.
    let issue_dt = Utc.from_utc_datetime(
        &d(2026, 5, 3).and_time(NaiveTime::from_hms_opt(0, 0, 0).expect("midnight")),
    );
    let orig_tax_inv = TaxInvoice {
        invoice_id: "INV-ACME-9001".to_string(),
        company: CompanyCode::new("US01"),
        series: "A".to_string(),
        folio: "9001".to_string(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 6, 2),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("Acme Motors Inc", "74-2291004", "US", "Detroit", "MI"),
        buyer: sample_party("BOMCAD Industrial LLC", "84-1199220", "US", "Austin", "TX"),
        payment_terms: "NET30".to_string(),
        payment_method: "EDI810".to_string(),
        payment_form: "30".to_string(),
        buyer_reference: Some("PO-2026-8100".to_string()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("VT-STATOR-400"),
                description: "400V Wound Stator Assembly".to_string(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("320.00"),
                line_total: dec("3200.00"),
                commodity_code: None,
                tax_category: "S".to_string(),
                tax_rate: dec("0.0825"),
                tax_amount: dec("264.00"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("VT-ROTOR-PM"),
                description: "Permanent Magnet Rotor".to_string(),
                quantity: dec("10"),
                unit: Unit::Ea,
                unit_price: dec("210.00"),
                line_total: dec("2100.00"),
                commodity_code: None,
                tax_category: "S".to_string(),
                tax_rate: dec("0.0825"),
                tax_amount: dec("173.25"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: dec("5300.00"),
        tax_total: dec("437.25"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("5737.25"),
        reference_po: Some("PO-2026-8100".to_string()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    let carrier = X12CarrierDetail {
        transport_method: "M".to_string(),
        scac: "UPSN".to_string(),
        routing: "UPS Freight".to_string(),
        ref_qualifier: Some("BM".to_string()),
        ref_value: Some("BOL-9001".to_string()),
    };
    let edi810 = Edi810::from_tax_invoice(&orig_tax_inv, Some(carrier.clone()));
    let wire = edi810.serialize(&X12EnvelopeConfig::default()).expect("serialize 810");

    assert!(wire.contains("BIG*20260503*INV-ACME-9001**PO-2026-8100***DI~"));
    assert!(wire.contains("TDS*573725~"), "TDS must encode implied N2 cents");
    assert!(wire.contains("TXI*TX*437.25*8.25***S~"));
    assert!(wire.contains("CAD*M***UPSN*UPS Freight**BM*BOL-9001~"));

    let (_, parsed_docs) = Edi810::parse(&wire).expect("parse 810");
    assert_eq!(parsed_docs.len(), 1);
    assert_eq!(parsed_docs[0].carrier, Some(carrier));

    let parsed_tax_inv = parsed_docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("convert 810 to canonical TaxInvoice");
    assert_eq!(parsed_tax_inv, orig_tax_inv);

    // 3. Flow parsed TaxInvoice directly into BOMCAD's 3-Way Match engine!
    let vendor_inv = tax_invoice_to_vendor_invoice(
        &parsed_tax_inv,
        VendorId::new("VEND-ACME"),
        Currency::USD,
        d(2026, 5, 3),
    )
    .expect("bridge TaxInvoice -> VendorInvoice");
    let match_res = three_way_match(&po, &vendor_inv, &MatchTolerance::strict(), "edi-ap-bot")
        .expect("3-way match");
    match match_res {
        ThreeWayMatchResult::Matched {
            lines,
            journal_entry,
        } => {
            assert_eq!(lines.len(), 2);
            journal_entry
                .validate_balanced()
                .expect("AP journal entry must be balanced");
        }
        other => panic!("expected clean ThreeWayMatchResult::Matched, got {other:?}"),
    }
}

#[test]
fn x12_envelope_rejects_bad_counts_and_mismatched_control_numbers() {
    let ack = Edi855 {
        purpose_code: "00".to_string(),
        ack_type: "AD".to_string(),
        po_number: "PO-NEG-1".to_string(),
        po_date: d(2026, 4, 10),
        vendor_order_number: None,
        ack_date: None,
        currency: Some(Currency::USD),
        references: vec![],
        parties: vec![],
        lines: vec![Edi855Line {
            line_no: 1,
            ordered_qty: dec("5"),
            unit: Unit::Ea,
            unit_price: dec("10"),
            part_id: PartId::new("P-1"),
            description: None,
            acks: vec![Edi855AckDetail {
                status: AckStatusCode::ItemAccepted,
                quantity: dec("5"),
                unit: Unit::Ea,
                date_qualifier: None,
                scheduled_date: None,
                part_qualifier: None,
                part_id: None,
            }],
        }],
    };

    let valid = ack.serialize(&X12EnvelopeConfig::default()).expect("serialize");
    // Valid baseline parses cleanly.
    X12Interchange::parse(&valid).expect("baseline valid");

    // 1. Bad SE segment count (off by 1).
    let bad_se_count = valid.replace("SE*7*0001~", "SE*99*0001~");
    assert_ne!(bad_se_count, valid, "replacement must take effect");
    let err = X12Interchange::parse(&bad_se_count).expect_err("bad SE count must fail");
    assert!(matches!(
        err,
        WireError::X12SegmentCountMismatch {
            expected: 99,
            actual: 7,
            ..
        }
    ));

    // 2. Mismatched ST02 vs SE02 control number.
    let bad_st_ctrl = valid.replace("SE*7*0001~", "SE*7*9999~");
    let err = X12Interchange::parse(&bad_st_ctrl).expect_err("bad ST/SE control must fail");
    assert!(matches!(
        err,
        WireError::X12ControlNumberMismatch { level: "ST/SE", .. }
    ));

    // 3. Bad GE01 transaction count.
    let bad_ge_count = valid.replace("GE*1*1~", "GE*2*1~");
    let err = X12Interchange::parse(&bad_ge_count).expect_err("bad GE count must fail");
    assert!(matches!(
        err,
        WireError::X12TransactionCountMismatch {
            expected: 2,
            actual: 1,
            ..
        }
    ));

    // 4. Mismatched GS06 vs GE02 control number.
    let bad_gs_ctrl = valid.replace("GE*1*1~", "GE*1*77~");
    let err = X12Interchange::parse(&bad_gs_ctrl).expect_err("bad GS/GE control must fail");
    assert!(matches!(
        err,
        WireError::X12ControlNumberMismatch { level: "GS/GE", .. }
    ));

    // 5. Mismatched ISA13 vs IEA02 control number.
    let bad_isa_ctrl = valid.replace("IEA*1*000000001~", "IEA*1*000000002~");
    let err = X12Interchange::parse(&bad_isa_ctrl).expect_err("bad ISA/IEA control must fail");
    assert!(matches!(
        err,
        WireError::X12ControlNumberMismatch {
            level: "ISA/IEA",
            ..
        }
    ));

    // 6. Truncated ISA header (< 106 chars).
    let err = X12Interchange::parse("ISA*00*short~").expect_err("short ISA must fail");
    assert!(matches!(err, WireError::X12Envelope(_)));
}

// ============================================================================
// 2. SAP IDoc Tests (MATMAS05, BOMMAT04, ORDERS05, INVOIC02 — XML & Flat-File)
// ============================================================================

#[test]
fn idoc_matmas05_xml_and_flat_roundtrip() {
    let control = EdiDc40::new("100001", "MATMAS05", "MATMAS", d(2026, 4, 15));
    let idoc = Matmas05Idoc {
        control,
        materials: vec![
            E1Maram {
                msgfn: "005".to_string(),
                matnr: "VT-INV-400V".to_string(),
                mtart: "FERT".to_string(),
                mbrsh: "M".to_string(),
                matkl: "POWERTRAIN".to_string(),
                meins: "EA".to_string(),
                brgew: dec("14.75"),
                ntgew: dec("13.20"),
                gewei: "KG".to_string(),
                descriptions: vec![
                    E1Maktm {
                        msgfn: "005".to_string(),
                        spras: "E".to_string(),
                        // Include XML `&` and flat-file `|` special characters to test escaping!
                        maktx: "400V Traction Inverter & Drive | Rev B".to_string(),
                        spras_iso: Some("EN".to_string()),
                    },
                    E1Maktm {
                        msgfn: "005".to_string(),
                        spras: "D".to_string(),
                        maktx: "400V Traktionswechselrichter".to_string(),
                        spras_iso: Some("DE".to_string()),
                    },
                ],
                plants: vec![
                    E1Marcm {
                        msgfn: "005".to_string(),
                        werks: "US-01".to_string(),
                        dismm: "PD".to_string(),
                        dispo: "P01".to_string(),
                        plifz: 14,
                        dzeit: 4,
                        eisbe: dec("25"),
                        bstmi: dec("10"),
                        beskz: "E".to_string(),
                        sobsl: String::new(),
                        lgpro: "FG".to_string(),
                    },
                    E1Marcm {
                        msgfn: "005".to_string(),
                        werks: "DE-01".to_string(),
                        dismm: "PD".to_string(),
                        dispo: "D02".to_string(),
                        plifz: 21,
                        dzeit: 6,
                        eisbe: dec("15"),
                        bstmi: dec("5"),
                        beskz: "E".to_string(),
                        sobsl: String::new(),
                        lgpro: "FG".to_string(),
                    },
                ],
            },
            E1Maram {
                msgfn: "005".to_string(),
                matnr: "VT-BUSBAR-PHANTOM".to_string(),
                mtart: "HALB".to_string(),
                mbrsh: "M".to_string(),
                matkl: "SUBASM".to_string(),
                meins: "EA".to_string(),
                brgew: dec("2.1"),
                ntgew: dec("2.1"),
                gewei: "KG".to_string(),
                descriptions: vec![E1Maktm {
                    msgfn: "005".to_string(),
                    spras: "E".to_string(),
                    maktx: "Phantom Busbar Sub-Assembly".to_string(),
                    spras_iso: Some("EN".to_string()),
                }],
                plants: vec![E1Marcm {
                    msgfn: "005".to_string(),
                    werks: "US-01".to_string(),
                    dismm: "PD".to_string(),
                    dispo: "P01".to_string(),
                    plifz: 0,
                    dzeit: 1,
                    eisbe: Decimal::ZERO,
                    bstmi: Decimal::ONE,
                    beskz: "E".to_string(),
                    sobsl: "50".to_string(),
                    lgpro: "WIP".to_string(),
                }],
            },
        ],
    };

    // XML round-trip
    let xml = idoc.to_xml().expect("MATMAS05 to_xml");
    assert!(xml.contains("<MATMAS05>"));
    assert!(xml.contains("<EDI_DC40 SEGMENT=\"1\">"));
    assert!(xml.contains("<SOBSL>50</SOBSL>"));
    let from_xml = Matmas05Idoc::parse_xml(&xml).expect("MATMAS05 parse_xml");
    assert_eq!(from_xml, idoc);

    // Flat-file round-trip
    let flat = idoc.to_flat().expect("MATMAS05 to_flat");
    assert!(flat.starts_with("EDI_DC40|TABNAM=EDI_DC40|MANDT=100|DOCNUM=0000000000100001|"));
    assert!(flat.contains("E1MARAM|"));
    assert!(flat.contains("E1MARCM|"));
    let from_flat = Matmas05Idoc::parse_flat(&flat).expect("MATMAS05 parse_flat");
    assert_eq!(from_flat, idoc);

    // Auto-detection on both XML and flat-file
    assert_eq!(
        SapIdoc::parse_auto(&xml).expect("auto xml"),
        SapIdoc::parse_auto(&flat).expect("auto flat")
    );

    // Bridge to bomcad-sap-bridge MARA/MARC rows
    let (mara, marc) = from_flat.to_s4_rows();
    assert_eq!(mara.len(), 2);
    assert_eq!(marc.len(), 3);
    assert!(marc.iter().any(|c| c.matnr == "VT-BUSBAR-PHANTOM" && c.is_phantom()));
}

#[test]
fn idoc_bommat04_multilevel_xml_and_flat_roundtrip() {
    let stko = vec![
        StkoRow {
            stlnr: "00001001".to_string(),
            matnr: "VT-INV-400V".to_string(),
            werks: "US-01".to_string(),
            stlan: "1".to_string(),
            stlal: "01".to_string(),
            bmeng: Decimal::ONE,
            bmein: "EA".to_string(),
            datuv: Some(d(2026, 1, 1)),
            datub: Some(d(2028, 12, 31)),
        },
        StkoRow {
            stlnr: "00001002".to_string(),
            matnr: "VT-PWR-MOD".to_string(),
            werks: "US-01".to_string(),
            stlan: "1".to_string(),
            stlal: "01".to_string(),
            bmeng: Decimal::ONE,
            bmein: "EA".to_string(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
        },
    ];
    let stpo = vec![
        StpoRow {
            stlnr: "00001001".to_string(),
            matnr: "VT-INV-400V".to_string(),
            idnrk: "VT-PWR-MOD".to_string(),
            menge: dec("2"),
            meins: "EA".to_string(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
            posnr: "0010".to_string(),
            werks: "US-01".to_string(),
        },
        StpoRow {
            stlnr: "00001001".to_string(),
            matnr: "VT-INV-400V".to_string(),
            idnrk: "VT-BUSBAR-PHANTOM".to_string(),
            menge: dec("1"),
            meins: "EA".to_string(),
            dumps: "X".to_string(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
            posnr: "0020".to_string(),
            werks: "US-01".to_string(),
        },
        StpoRow {
            stlnr: "00001002".to_string(),
            matnr: "VT-PWR-MOD".to_string(),
            idnrk: "VT-IGBT-650V".to_string(),
            menge: dec("6"),
            meins: "EA".to_string(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
            posnr: "0010".to_string(),
            werks: "US-01".to_string(),
        },
    ];

    let control = EdiDc40::new("200002", "BOMMAT04", "BOMMAT", d(2026, 4, 15));
    let idoc = Bommat04Idoc::from_s4_rows(control, &stko, &stpo);
    assert_eq!(idoc.boms.len(), 2);

    let xml = idoc.to_xml().expect("BOMMAT04 xml");
    assert!(xml.contains("<E1STZUM SEGMENT=\"1\">"));
    assert!(xml.contains("<E1MASTM SEGMENT=\"1\">"));
    assert!(xml.contains("<E1STKOM SEGMENT=\"1\">"));
    assert!(xml.contains("<E1STPOM SEGMENT=\"1\">"));
    let from_xml = Bommat04Idoc::parse_xml(&xml).expect("BOMMAT04 parse_xml");
    assert_eq!(from_xml, idoc);

    let flat = idoc.to_flat().expect("BOMMAT04 flat");
    let from_flat = Bommat04Idoc::parse_flat(&flat).expect("BOMMAT04 parse_flat");
    assert_eq!(from_flat, idoc);

    let (rt_stko, rt_stpo) = from_flat.to_s4_rows();
    assert_eq!(rt_stko, stko);
    assert_eq!(rt_stpo, stpo);
}

#[test]
fn idoc_orders05_po_and_sales_order_xml_and_flat_roundtrip() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("ops-admin");

    // 1. PurchaseOrder <-> ORDERS05 (XML & flat-file)
    let po = PurchaseOrder::draft(
        "PO-IDOC-501",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-BOSCH"),
        Currency::EUR,
        Currency::USD,
        dec("1.08"),
        Some("RFQ-99".to_string()),
        vec![PoLine {
            line_no: 10,
            part_id: PartId::new("VT-CTRL-PCB"),
            description: "Inverter Gate Driver PCB".to_string(),
            ordered_qty: dec("50"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("92.50"),
            weight_kg_per_unit: None,
            wbs_id: Some(WbsId::new("WBS-ETO-77")),
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &admin,
        &store,
        "test",
    )
    .expect("draft PO");

    let po_idoc = Orders05Idoc::from_purchase_order(
        &po,
        EdiDc40::new("300001", "ORDERS05", "ORDERS", d(2026, 4, 15)),
    );
    let po_xml = po_idoc.to_xml().expect("ORDERS05 PO xml");
    let po_flat = po_idoc.to_flat().expect("ORDERS05 PO flat");
    assert_eq!(Orders05Idoc::parse_xml(&po_xml).expect("parse xml"), po_idoc);
    let po_parsed = Orders05Idoc::parse_flat(&po_flat).expect("parse flat");
    assert_eq!(po_parsed, po_idoc);

    let store_po = InMemoryEventStore::new();
    let imported_po = po_parsed
        .to_purchase_order(
            &PoImportDefaults {
                company: CompanyCode::new("FALLBACK"),
                plant: PlantId::new("FALLBACK"),
                vendor_id: VendorId::new("FALLBACK"),
                functional_currency: Currency::USD,
                fx_rate_to_functional: dec("1.08"),
            },
            &admin,
            &store_po,
            "idoc-import",
        )
        .expect("import PO");
    assert_eq!(imported_po.id, po.id);
    assert_eq!(imported_po.currency, Currency::EUR);
    assert_eq!(imported_po.fx_rate_to_functional, dec("1.08"));
    assert_eq!(imported_po.lines, po.lines);

    // 2. SalesOrder <-> ORDERS05 (XML & flat-file)
    let so = SalesOrder::create(
        "SO-IDOC-701",
        CompanyCode::new("DE01"),
        PlantId::new("DE-01"),
        CustomerId::new("CUST-BMW"),
        None,
        Some("BMW-PO-44912".to_string()),
        Currency::EUR,
        Currency::EUR,
        Decimal::ONE,
        d(2026, 4, 15),
        d(2026, 5, 30),
        vec![SalesOrderLine {
            line_no: 10,
            part_id: PartId::new("VT-INV-400V"),
            description: "400V Traction Inverter".to_string(),
            ordered_qty: dec("12"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("1450.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("1450.00"),
            line_total: dec("17400.00"),
            commodity_code: None,
            wbs_id: Some(WbsId::new("WBS-BMW-EV")),
            source_plant: Some(PlantId::new("DE-01")),
            fulfillment_path: None,
            promised_date: Some(d(2026, 5, 28)),
        }],
        None,
        &admin,
        &store,
        "test",
    )
    .expect("create SO");

    let so_idoc = Orders05Idoc::from_sales_order(
        &so,
        EdiDc40::new("300002", "ORDERS05", "ORDERS", d(2026, 4, 15)),
    );
    let so_xml = so_idoc.to_xml().expect("ORDERS05 SO xml");
    let so_flat = so_idoc.to_flat().expect("ORDERS05 SO flat");
    assert_eq!(Orders05Idoc::parse_xml(&so_xml).expect("parse xml"), so_idoc);
    let so_parsed = Orders05Idoc::parse_flat(&so_flat).expect("parse flat");
    assert_eq!(so_parsed, so_idoc);

    let store_so = InMemoryEventStore::new();
    let imported_so = so_parsed
        .to_sales_order(
            &SoImportDefaults {
                company: CompanyCode::new("FALLBACK"),
                plant: PlantId::new("FALLBACK"),
                customer_id: CustomerId::new("FALLBACK"),
                functional_currency: Currency::EUR,
                fx_rate_to_functional: Decimal::ONE,
            },
            &admin,
            &store_so,
            "idoc-import",
        )
        .expect("import SO");
    assert_eq!(imported_so.id, so.id);
    assert_eq!(imported_so.customer_id, so.customer_id);
    assert_eq!(imported_so.customer_po, so.customer_po);
    assert_eq!(imported_so.subtotal, so.subtotal);
    assert_eq!(imported_so.lines, so.lines);
}

#[test]
fn idoc_invoic02_to_canonical_tax_invoice_xml_and_flat_roundtrip() {
    let issue_dt = Utc.from_utc_datetime(
        &d(2026, 5, 10).and_time(NaiveTime::from_hms_opt(0, 0, 0).expect("midnight")),
    );
    let orig = TaxInvoice {
        invoice_id: "INV-DE-2026-441".to_string(),
        company: CompanyCode::new("DE01"),
        series: "RE".to_string(),
        folio: "441".to_string(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 6, 9),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("BOMCAD GmbH", "DE123456789", "DE", "Munich", "BY"),
        buyer: sample_party("Kestrel Motion Systems AG", "DE987654321", "DE", "Stuttgart", "BW"),
        payment_terms: "NET30".to_string(),
        payment_method: "IDOC_INVOIC02".to_string(),
        payment_form: "30".to_string(),
        buyer_reference: Some("PO-EURO-778".to_string()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("VT-INV-400V"),
                description: "400V Traction Inverter".to_string(),
                quantity: dec("5"),
                unit: Unit::Ea,
                unit_price: dec("1400.00"),
                line_total: dec("7000.00"),
                commodity_code: None,
                tax_category: "S".to_string(),
                tax_rate: dec("0.19"),
                tax_amount: dec("1330.00"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("VT-HARNESS-HV"),
                description: "HV Shielded Cable Harness".to_string(),
                quantity: dec("5"),
                unit: Unit::Ea,
                unit_price: dec("220.00"),
                line_total: dec("1100.00"),
                commodity_code: None,
                tax_category: "S".to_string(),
                tax_rate: dec("0.19"),
                tax_amount: dec("209.00"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: dec("8100.00"),
        tax_total: dec("1539.00"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("9639.00"),
        reference_po: Some("PO-EURO-778".to_string()),
        reference_so: Some("SO-DE-102".to_string()),
        wbs_id: Some(WbsId::new("WBS-EU-EV")),
        partner_company: None,
    };

    let idoc = Invoic02Idoc::from_tax_invoice(
        &orig,
        EdiDc40::new("400001", "INVOIC02", "INVOIC", d(2026, 5, 10)),
    );

    let xml = idoc.to_xml().expect("INVOIC02 xml");
    assert!(xml.contains("<E1EDK04 SEGMENT=\"1\">"));
    assert!(xml.contains("<E1EDP26 SEGMENT=\"1\">"));
    assert!(xml.contains("<E1EDS01 SEGMENT=\"1\">"));
    let from_xml = Invoic02Idoc::parse_xml(&xml).expect("parse INVOIC02 xml");
    assert_eq!(from_xml, idoc);

    let flat = idoc.to_flat().expect("INVOIC02 flat");
    let from_flat = Invoic02Idoc::parse_flat(&flat).expect("parse INVOIC02 flat");
    assert_eq!(from_flat, idoc);

    let tax_inv_xml = from_xml
        .to_tax_invoice(CompanyCode::new("DE01"))
        .expect("INVOIC02 xml -> TaxInvoice");
    let tax_inv_flat = from_flat
        .to_tax_invoice(CompanyCode::new("DE01"))
        .expect("INVOIC02 flat -> TaxInvoice");
    assert_eq!(tax_inv_xml, orig);
    assert_eq!(tax_inv_flat, orig);

    // Negative check: corrupt E1EDS01(011) grand total -> rejected!
    let bad_flat = flat.replace("E1EDS01|SUMID=011|SUMME=9639", "E1EDS01|SUMID=011|SUMME=9999");
    let bad_idoc = Invoic02Idoc::parse_flat(&bad_flat).expect("syntax still parses");
    let err = bad_idoc
        .to_tax_invoice(CompanyCode::new("DE01"))
        .expect_err("reconciliation mismatch must fail");
    assert!(matches!(err, WireError::IdocParse(_)));
}

// ============================================================================
// 3. SAP S/4HANA OData v4 Tests ($metadata, Query Parser, Live Axum Router)
// ============================================================================

fn build_s4_dataset() -> Arc<ODataDataset> {
    let mut ext = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_company("DE01", Currency::EUR)
        .with_plant("US-01", "US01")
        .with_plant("DE-01", "DE01");

    ext.mara = vec![
        MaraRow {
            matnr: "VT-INV-400V".to_string(),
            mtart: "FERT".to_string(),
            meins: "EA".to_string(),
            maktx: "400V Traction Inverter".to_string(),
            brgew: dec("14.5"),
            gewei: "KG".to_string(),
        },
        MaraRow {
            matnr: "VT-INV-800V".to_string(),
            mtart: "FERT".to_string(),
            meins: "EA".to_string(),
            maktx: "800V SiC Traction Inverter".to_string(),
            brgew: dec("18.2"),
            gewei: "KG".to_string(),
        },
        MaraRow {
            matnr: "VT-PWR-MOD".to_string(),
            mtart: "HALB".to_string(),
            meins: "EA".to_string(),
            maktx: "Power Module Sub-Assembly".to_string(),
            brgew: dec("6.4"),
            gewei: "KG".to_string(),
        },
        MaraRow {
            matnr: "VT-RAW-CAP".to_string(),
            mtart: "ROH".to_string(),
            meins: "EA".to_string(),
            maktx: "DC Link Film Capacitor".to_string(),
            brgew: dec("0.8"),
            gewei: "KG".to_string(),
        },
        MaraRow {
            matnr: "VT-RAW-IGBT".to_string(),
            mtart: "ROH".to_string(),
            meins: "EA".to_string(),
            maktx: "SiC IGBT Half-Bridge Die".to_string(),
            brgew: dec("0.35"),
            gewei: "KG".to_string(),
        },
    ];

    ext.marc = vec![
        MarcRow {
            matnr: "VT-INV-400V".to_string(),
            werks: "US-01".to_string(),
            dismm: "PD".to_string(),
            plifz: 14,
            eisbe: dec("20"),
            beskz: "E".to_string(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-INV-400V".to_string(),
            werks: "DE-01".to_string(),
            dismm: "PD".to_string(),
            plifz: 18,
            eisbe: dec("10"),
            beskz: "E".to_string(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-INV-800V".to_string(),
            werks: "DE-01".to_string(),
            dismm: "PD".to_string(),
            plifz: 21,
            eisbe: dec("12"),
            beskz: "E".to_string(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-PWR-MOD".to_string(),
            werks: "US-01".to_string(),
            dismm: "PD".to_string(),
            plifz: 7,
            eisbe: dec("30"),
            beskz: "E".to_string(),
            sobsl: "50".to_string(),
        },
        MarcRow {
            matnr: "VT-RAW-CAP".to_string(),
            werks: "US-01".to_string(),
            dismm: "VB".to_string(),
            plifz: 10,
            eisbe: dec("100"),
            beskz: "F".to_string(),
            sobsl: String::new(),
        },
        MarcRow {
            matnr: "VT-RAW-IGBT".to_string(),
            werks: "US-01".to_string(),
            dismm: "PD".to_string(),
            plifz: 28,
            eisbe: dec("200"),
            beskz: "F".to_string(),
            sobsl: String::new(),
        },
    ];

    ext.stko = vec![
        StkoRow {
            stlnr: "BOM-400V".to_string(),
            matnr: "VT-INV-400V".to_string(),
            werks: "US-01".to_string(),
            stlan: "1".to_string(),
            stlal: "01".to_string(),
            bmeng: Decimal::ONE,
            bmein: "EA".to_string(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
        },
        StkoRow {
            stlnr: "BOM-800V".to_string(),
            matnr: "VT-INV-800V".to_string(),
            werks: "DE-01".to_string(),
            stlan: "1".to_string(),
            stlal: "01".to_string(),
            bmeng: Decimal::ONE,
            bmein: "EA".to_string(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
        },
    ];
    ext.stpo = vec![
        StpoRow {
            stlnr: "BOM-400V".to_string(),
            matnr: "VT-INV-400V".to_string(),
            idnrk: "VT-PWR-MOD".to_string(),
            menge: dec("2"),
            meins: "EA".to_string(),
            dumps: "X".to_string(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
            posnr: "0010".to_string(),
            werks: "US-01".to_string(),
        },
        StpoRow {
            stlnr: "BOM-400V".to_string(),
            matnr: "VT-INV-400V".to_string(),
            idnrk: "VT-RAW-CAP".to_string(),
            menge: dec("4"),
            meins: "EA".to_string(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
            posnr: "0020".to_string(),
            werks: "US-01".to_string(),
        },
        StpoRow {
            stlnr: "BOM-800V".to_string(),
            matnr: "VT-INV-800V".to_string(),
            idnrk: "VT-RAW-IGBT".to_string(),
            menge: dec("6"),
            meins: "EA".to_string(),
            dumps: String::new(),
            datuv: Some(d(2026, 1, 1)),
            datub: None,
            posnr: "0010".to_string(),
            werks: "DE-01".to_string(),
        },
    ];

    ext.vbak = vec![
        VbakRow {
            vbeln: "SO-1001".to_string(),
            vkorg: "US01".to_string(),
            kunnr: "CUST-RIVIAN".to_string(),
            waerk: "USD".to_string(),
            bstnk: "RIV-PO-11".to_string(),
            audat: Some(d(2026, 4, 1)),
            vdatu: Some(d(2026, 5, 1)),
        },
        VbakRow {
            vbeln: "SO-1002".to_string(),
            vkorg: "DE01".to_string(),
            kunnr: "CUST-PORSCHE".to_string(),
            waerk: "EUR".to_string(),
            bstnk: "POR-PO-88".to_string(),
            audat: Some(d(2026, 4, 3)),
            vdatu: Some(d(2026, 5, 15)),
        },
        VbakRow {
            vbeln: "SO-1003".to_string(),
            vkorg: "US01".to_string(),
            kunnr: "CUST-LUCID".to_string(),
            waerk: "USD".to_string(),
            bstnk: "LUC-PO-05".to_string(),
            audat: Some(d(2026, 4, 4)),
            vdatu: Some(d(2026, 5, 20)),
        },
    ];
    ext.vbap = vec![
        VbapRow {
            vbeln: "SO-1001".to_string(),
            posnr: "000010".to_string(),
            matnr: "VT-INV-400V".to_string(),
            werks: "US-01".to_string(),
            kwmeng: dec("10"),
            netwr: dec("15000.00"),
            bstnk: "RIV-PO-11".to_string(),
            vrkme: "EA".to_string(),
        },
        VbapRow {
            vbeln: "SO-1002".to_string(),
            posnr: "000010".to_string(),
            matnr: "VT-INV-800V".to_string(),
            werks: "DE-01".to_string(),
            kwmeng: dec("20"),
            netwr: dec("42000.00"),
            bstnk: "POR-PO-88".to_string(),
            vrkme: "EA".to_string(),
        },
        VbapRow {
            vbeln: "SO-1003".to_string(),
            posnr: "000010".to_string(),
            matnr: "VT-INV-400V".to_string(),
            werks: "US-01".to_string(),
            kwmeng: dec("5"),
            netwr: dec("7500.00"),
            bstnk: "LUC-PO-05".to_string(),
            vrkme: "EA".to_string(),
        },
    ];

    ext.ekko = vec![
        EkkoRow {
            ebeln: "4500000101".to_string(),
            bukrs: "US01".to_string(),
            lifnr: "VEND-INFINEON".to_string(),
            waers: "USD".to_string(),
            bedat: Some(d(2026, 4, 2)),
        },
        EkkoRow {
            ebeln: "4500000102".to_string(),
            bukrs: "DE01".to_string(),
            lifnr: "VEND-SEMIKRON".to_string(),
            waers: "EUR".to_string(),
            bedat: Some(d(2026, 4, 5)),
        },
    ];
    ext.ekpo = vec![
        EkpoRow {
            ebeln: "4500000101".to_string(),
            ebelp: "00010".to_string(),
            matnr: "VT-RAW-IGBT".to_string(),
            werks: "US-01".to_string(),
            menge: dec("100"),
            netpr: dec("45.00"),
            knttp: String::new(),
            ps_psp_pnr: String::new(),
            meins: "EA".to_string(),
        },
        EkpoRow {
            ebeln: "4500000102".to_string(),
            ebelp: "00010".to_string(),
            matnr: "VT-RAW-CAP".to_string(),
            werks: "DE-01".to_string(),
            menge: dec("500"),
            netpr: dec("12.50"),
            knttp: "Q".to_string(),
            ps_psp_pnr: "WBS-DE-800V".to_string(),
            meins: "EA".to_string(),
        },
    ];

    ext.mb51 = vec![
        Mb51Row {
            mblnr: "5000001001".to_string(),
            bwart: "101".to_string(),
            matnr: "VT-RAW-IGBT".to_string(),
            werks: "US-01".to_string(),
            lgort: "RAW".to_string(),
            menge: dec("100"),
            dmbtr: dec("4500.00"),
            waers: "USD".to_string(),
            budat: d(2026, 4, 8),
            meins: "EA".to_string(),
            shkzg: "S".to_string(),
            ebeln: "4500000101".to_string(),
            aufnr: String::new(),
        },
        Mb51Row {
            mblnr: "5000001002".to_string(),
            bwart: "261".to_string(),
            matnr: "VT-RAW-IGBT".to_string(),
            werks: "US-01".to_string(),
            lgort: "RAW".to_string(),
            menge: dec("24"),
            dmbtr: dec("1080.00"),
            waers: "USD".to_string(),
            budat: d(2026, 4, 9),
            meins: "EA".to_string(),
            shkzg: "H".to_string(),
            ebeln: String::new(),
            aufnr: "1000442".to_string(),
        },
    ];

    Arc::new(ODataDataset::from_s4_extract(&ext))
}

fn odata_router(dataset: Arc<ODataDataset>) -> axum::Router {
    axum::Router::new().fallback(move |req: Request<Body>| {
        let ds = Arc::clone(&dataset);
        async move {
            let method = req.method().clone();
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let bytes = to_bytes(req.into_body(), 1024 * 1024)
                .await
                .unwrap_or_default();
            dispatch_live_odata(ds.as_ref(), &method, &path, &query, &bytes).await
        }
    })
}

async fn send_get(app: &axum::Router, uri: &str) -> (StatusCode, String, String) {
    let req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())
        .expect("build GET request");
    let resp = app.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let odata_ver = resp
        .headers()
        .get(ODATA_VERSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    (status, odata_ver, String::from_utf8(bytes.to_vec()).expect("utf8"))
}

#[tokio::test]
async fn odata_v4_metadata_xml_and_query_parser() {
    let app = odata_router(build_s4_dataset());

    let (status, ver, body) = send_get(&app, "/sap/opu/odata4/bomcad/$metadata").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    assert!(body.contains("<edmx:Edmx Version=\"4.0\""));

    // Verify well-formed XML via quick-xml and confirm all 5 S/4HANA EntitySets are declared.
    let mut reader = Reader::from_str(&body);
    let mut entity_sets = Vec::new();
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf).expect("valid EDMX XML") {
            Event::Empty(e) | Event::Start(e) if e.name().as_ref() == b"EntitySet" => {
                for attr in e.attributes().flatten() {
                    if attr.key.as_ref() == b"Name" {
                        entity_sets.push(String::from_utf8_lossy(&attr.value).into_owned());
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    assert_eq!(
        entity_sets,
        vec![
            "A_Product",
            "MaterialBOM",
            "A_SalesOrder",
            "PurchaseOrder",
            "A_MaterialDocumentHeader",
        ]
    );

    // Direct query parser tests (including error handling on invalid queries).
    let parsed = ODataQuery::parse(
        "$filter=(ProductType eq 'FERT' or GrossWeight ge 6.0) and startswith(Product,'VT-') and contains(ProductDescription,'Inverter')&$orderby=GrossWeight desc,Product asc&$top=10&$skip=2&$select=Product,GrossWeight&$count=true&$expand=to_Plant",
    )
    .expect("complex ODataQuery parse");
    assert!(parsed.filter.is_some());
    assert_eq!(parsed.top, Some(10));
    assert_eq!(parsed.skip, Some(2));
    assert_eq!(parsed.orderby.len(), 2);
    assert_eq!(parsed.select, vec!["Product", "GrossWeight"]);
    assert!(parsed.count);
    assert_eq!(parsed.expand, vec!["to_Plant"]);

    assert!(ODataQuery::parse("$filter=Product eq 'unterminated").is_err());
    assert!(ODataQuery::parse("$top=notanumber").is_err());
    assert!(ODataQuery::parse("$count=maybe").is_err());
}

#[tokio::test]
async fn odata_v4_live_http_all_five_entity_sets_and_post_sales_order() {
    let ds = build_s4_dataset();
    let app = odata_router(ds.clone());

    // 1. A_Product: compound $filter (eq, or, ge, contains) + $orderby desc + $top/$skip + $count=true + $select
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=ProductType%20eq%20%27FERT%27%20or%20(GrossWeight%20ge%205%20and%20contains(Product,%27MOD%27))&$orderby=GrossWeight%20desc&$top=2&$skip=0&$count=true&$select=Product,ProductType,GrossWeight",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        v["@odata.context"],
        "/sap/opu/odata4/bomcad/$metadata#A_Product(Product,ProductType,GrossWeight)"
    );
    assert_eq!(v["@odata.count"], 3, "count must reflect pre-$top filtered total");
    let rows = v["value"].as_array().expect("value array");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["Product"], "VT-INV-800V");
    assert_eq!(rows[1]["Product"], "VT-INV-400V");
    // $select projected away unselected fields and unexpanded nav props.
    assert!(rows[0].get("ProductDescription").is_none());
    assert!(rows[0].get("to_Plant").is_none());

    // 1b. A_Product: startswith + ne
    let (status, _, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=startswith(Product,%27VT-RAW%27)%20and%20GrossWeight%20lt%200.5&$count=true",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["@odata.count"], 1);
    assert_eq!(v["value"][0]["Product"], "VT-RAW-IGBT");

    // 1c. A_Product('MATNR') single-key lookup + $expand=to_Plant + 404 check
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product(%27VT-INV-400V%27)?$expand=to_Plant",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let single: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        single["@odata.context"],
        "/sap/opu/odata4/bomcad/$metadata#A_Product/$entity"
    );
    assert_eq!(single["Product"], "VT-INV-400V");
    assert_eq!(single["to_Plant"].as_array().expect("plants").len(), 2);

    let (not_found_status, ver_404, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product(%27DOES-NOT-EXIST%27)",
    )
    .await;
    assert_eq!(not_found_status, StatusCode::NOT_FOUND);
    assert_eq!(ver_404, "4.0");

    // 2. MaterialBOM: $filter + $expand=to_BillOfMaterialItem + $count=true
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM?$filter=Plant%20eq%20%27US-01%27&$expand=to_BillOfMaterialItem&$count=true",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let bom_v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(bom_v["@odata.count"], 1);
    assert_eq!(bom_v["value"][0]["BillOfMaterial"], "BOM-400V");
    let bom_items = bom_v["value"][0]["to_BillOfMaterialItem"]
        .as_array()
        .expect("expanded BOM items");
    assert_eq!(bom_items.len(), 2);
    assert_eq!(bom_items[0]["IsPhantomItem"], true);

    // 3. A_SalesOrder: $filter + $orderby desc + $skip=1 + $top=1 + $count=true + $select
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$filter=TotalNetAmount%20gt%205000&$orderby=TotalNetAmount%20desc&$skip=1&$top=1&$count=true&$select=SalesOrder,SoldToParty,TotalNetAmount",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let so_v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(so_v["@odata.count"], 3);
    assert_eq!(so_v["value"].as_array().expect("arr").len(), 1);
    // Ordered desc: SO-1002 (42000), SO-1001 (15000), SO-1003 (7500) -> skip 1 takes SO-1001.
    assert_eq!(so_v["value"][0]["SalesOrder"], "SO-1001");
    assert_eq!(so_v["value"][0]["SoldToParty"], "CUST-RIVIAN");

    // 3b. POST A_SalesOrder -> live creation + subsequent GET verification
    let post_payload = json!({
        "SalesOrder": "SO-9001",
        "SalesOrderType": "OR",
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-VOLTTRACK",
        "PurchaseOrderByCustomer": "VT-CUST-PO-9001",
        "TransactionCurrency": "USD",
        "SalesOrderDate": "2026-04-12",
        "RequestedDeliveryDate": "2026-05-12",
        "Plant": "US-01",
        "to_Item": [
            {
                "Material": "VT-INV-400V",
                "SalesOrderItemText": "400V Traction Inverter",
                "RequestedQuantity": 4,
                "RequestedQuantityUnit": "EA",
                "UnitPrice": 1500.00
            },
            {
                "Material": "VT-RAW-CAP",
                "SalesOrderItemText": "Spare DC Capacitor",
                "RequestedQuantity": "10",
                "RequestedQuantityUnit": "EA",
                "UnitPrice": "45.50"
            }
        ]
    });
    let post_req = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(post_payload.to_string()))
        .expect("build POST");
    let post_resp = app.clone().oneshot(post_req).await.expect("POST oneshot");
    assert_eq!(post_resp.status(), StatusCode::CREATED);
    assert_eq!(
        post_resp
            .headers()
            .get(ODATA_VERSION_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("4.0")
    );
    assert_eq!(
        post_resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok()),
        Some("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder('SO-9001')")
    );
    let created_bytes = to_bytes(post_resp.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let created_v: Value = serde_json::from_slice(&created_bytes).expect("json");
    assert_eq!(created_v["SalesOrder"], "SO-9001");
    assert_eq!(created_v["TotalNetAmount"], "6455.00");
    assert_eq!(ds.sales_order_count(), 4);

    // Fetch newly created order back via single-key GET with $expand=to_Item
    let (status, _, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder(%27SO-9001%27)?$expand=to_Item",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let fetched: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(fetched["SoldToParty"], "CUST-VOLTTRACK");
    assert_eq!(fetched["to_Item"].as_array().expect("items").len(), 2);

    // 4. PurchaseOrder: $filter + $expand=to_PurchaseOrderItem + $count=true
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder?$filter=DocumentCurrency%20eq%20%27EUR%27%20and%20TotalNetAmount%20ge%205000&$expand=to_PurchaseOrderItem&$count=true",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let po_v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(po_v["@odata.count"], 1);
    assert_eq!(po_v["value"][0]["PurchaseOrder"], "4500000102");
    assert_eq!(
        po_v["value"][0]["to_PurchaseOrderItem"][0]["WBSElement"],
        "WBS-DE-800V"
    );

    // 5. A_MaterialDocumentHeader: $filter + $orderby + $expand=to_MaterialDocumentItem + $count=true
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader?$filter=GoodsMovementCode%20eq%20%2701%27&$orderby=PostingDate%20desc&$expand=to_MaterialDocumentItem&$count=true",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let md_v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(md_v["@odata.count"], 1);
    assert_eq!(md_v["value"][0]["MaterialDocument"], "5000001001");
    assert_eq!(
        md_v["value"][0]["to_MaterialDocumentItem"][0]["GoodsMovementType"],
        "101"
    );

    // 6. Malformed $filter returns 400 Bad Request with OData-Version: 4.0 and error envelope.
    let (bad_status, bad_ver, bad_body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Product%20bogusop%20%27X%27",
    )
    .await;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_ver, "4.0");
    let err_json: Value = serde_json::from_str(&bad_body).expect("err json");
    assert_eq!(err_json["error"]["code"], "400");
}

#[test]
fn x12_multi_group_multi_transaction_interchange_and_810_credit_note() {
    let cfg = X12EnvelopeConfig::default();

    let po1 = Edi850 {
        purpose_code: "00".to_string(),
        order_type_code: "NE".to_string(),
        po_number: "PO-BATCH-1".to_string(),
        po_date: d(2026, 4, 15),
        currency: Currency::USD,
        fx_rate: None,
        references: vec![],
        dates: vec![],
        parties: vec![],
        lines: vec![bomcad_wire::Edi850Line {
            line_no: 1,
            ordered_qty: dec("5"),
            unit: Unit::Ea,
            unit_price: dec("100"),
            part_qualifier: "BP".to_string(),
            part_id: PartId::new("P-100"),
            vendor_part_id: None,
            description: "Part 100".to_string(),
            expected_delivery: None,
            wbs_id: None,
        }],
    };
    let po2 = Edi850 {
        po_number: "PO-BATCH-2".to_string(),
        ..po1.clone()
    };
    let ack = Edi855 {
        purpose_code: "00".to_string(),
        ack_type: "AD".to_string(),
        po_number: "PO-BATCH-1".to_string(),
        po_date: d(2026, 4, 15),
        vendor_order_number: None,
        ack_date: None,
        currency: Some(Currency::USD),
        references: vec![],
        parties: vec![],
        lines: vec![Edi855Line {
            line_no: 1,
            ordered_qty: dec("5"),
            unit: Unit::Ea,
            unit_price: dec("100"),
            part_id: PartId::new("P-100"),
            description: None,
            acks: vec![Edi855AckDetail {
                status: AckStatusCode::ItemAccepted,
                quantity: dec("5"),
                unit: Unit::Ea,
                date_qualifier: None,
                scheduled_date: None,
                part_qualifier: None,
                part_id: None,
            }],
        }],
    };

    let ic = X12Interchange {
        isa: cfg.build_isa(),
        groups: vec![
            GsGroup {
                functional_id: "PO".to_string(),
                app_sender_code: "BOMCAD".to_string(),
                app_receiver_code: "PARTNER".to_string(),
                date: "20260415".to_string(),
                time: "1200".to_string(),
                control_number: "10".to_string(),
                agency_code: "X".to_string(),
                version: "005010".to_string(),
                transactions: vec![
                    StTransaction {
                        transaction_set_id: "850".to_string(),
                        control_number: "0001".to_string(),
                        implementation_ref: None,
                        segments: po1.to_segments(),
                    },
                    StTransaction {
                        transaction_set_id: "850".to_string(),
                        control_number: "0002".to_string(),
                        implementation_ref: None,
                        segments: po2.to_segments(),
                    },
                ],
            },
            GsGroup {
                functional_id: "PR".to_string(),
                app_sender_code: "BOMCAD".to_string(),
                app_receiver_code: "PARTNER".to_string(),
                date: "20260415".to_string(),
                time: "1201".to_string(),
                control_number: "11".to_string(),
                agency_code: "X".to_string(),
                version: "005010".to_string(),
                transactions: vec![StTransaction {
                    transaction_set_id: "855".to_string(),
                    control_number: "0003".to_string(),
                    implementation_ref: None,
                    segments: ack.to_segments(),
                }],
            },
        ],
    };

    let wire = ic.serialize().expect("serialize multi-group");
    assert!(wire.contains("GE*2*10~"));
    assert!(wire.contains("GE*1*11~"));
    assert!(wire.contains("IEA*2*000000001~"));

    let parsed = X12Interchange::parse(&wire).expect("parse multi-group");
    assert_eq!(parsed.groups.len(), 2);
    let pos: Vec<Edi850> = parsed
        .transactions_of_type("850")
        .map(|tx| Edi850::from_transaction(tx).expect("850"))
        .collect();
    assert_eq!(pos, vec![po1, po2]);
    let acks: Vec<Edi855> = parsed
        .transactions_of_type("855")
        .map(|tx| Edi855::from_transaction(tx).expect("855"))
        .collect();
    assert_eq!(acks, vec![ack]);

    // Verify 810 Credit Note + summary-level TXI allocation + TDS mismatch guard.
    let credit_810 = Edi810 {
        invoice_date: d(2026, 5, 15),
        invoice_number: "CN-2026-01".to_string(),
        po_date: None,
        po_number: Some("PO-BATCH-1".to_string()),
        transaction_type: "CR".to_string(),
        currency: Currency::EUR,
        fx_rate: None,
        references: vec![],
        parties: vec![],
        payment_terms: Some("NET15".to_string()),
        net_days: Some(15),
        due_date: None,
        lines: vec![bomcad_wire::Edi810Line {
            line_no: 1,
            quantity: dec("2"),
            unit: Unit::Ea,
            unit_price: dec("100.00"),
            part_id: PartId::new("P-100"),
            description: "Returned part".to_string(),
            taxes: vec![],
        }],
        total_amount: dec("238.00"),
        summary_taxes: vec![bomcad_wire::X12TaxInfo {
            tax_type: "VA".to_string(),
            amount: dec("38.00"),
            percent: Some(dec("19")),
            tax_category: Some("S".to_string()),
        }],
        carrier: None,
    };
    let cn_wire = credit_810.serialize(&cfg).expect("serialize credit note");
    let (_, parsed_cns) = Edi810::parse(&cn_wire).expect("parse credit note");
    let cn_tax = parsed_cns[0]
        .to_tax_invoice(CompanyCode::new("DE01"))
        .expect("credit note -> TaxInvoice");
    assert_eq!(cn_tax.kind, InvoiceKind::CreditNote);
    assert_eq!(cn_tax.tax_total, dec("38.00"));
    assert_eq!(cn_tax.lines[0].tax_amount, dec("38.00"));
    assert_eq!(cn_tax.grand_total, dec("238.00"));

    // Corrupt TDS total -> to_tax_invoice must reject!
    let bad_tds = cn_wire.replace("TDS*23800~", "TDS*99900~");
    let (_, bad_parsed) = Edi810::parse(&bad_tds).expect("envelope parses");
    assert!(bad_parsed[0].to_tax_invoice(CompanyCode::new("DE01")).is_err());
}

#[tokio::test]
async fn odata_v4_bomcad_aggregate_bridge_and_auto_so_id() {
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("odata-admin");
    let po = PurchaseOrder::draft(
        "PO-LIVE-77",
        CompanyCode::new("US01"),
        PlantId::new("US-01"),
        VendorId::new("VEND-LIVE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("VT-MOTOR-200KW"),
            description: "200kW Traction Motor".to_string(),
            ordered_qty: dec("4"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("2500.00"),
            weight_kg_per_unit: None,
            wbs_id: Some(WbsId::new("WBS-MOTOR-1")),
            expected_delivery: Some(d(2026, 6, 1)),
        }],
        &admin,
        &store,
        "test",
    )
    .expect("draft PO");

    let ds = Arc::new(ODataDataset::new());
    ds.insert_bomcad_purchase_order(&po);
    let app = odata_router(ds.clone());

    // Single-key lookup on bridged BOMCAD PO with expanded items.
    let (status, ver, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder('PO-LIVE-77')?$expand=to_PurchaseOrderItem",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ver, "4.0");
    let v: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(v["PurchaseOrder"], "PO-LIVE-77");
    assert_eq!(v["TotalNetAmount"], "10000.00");
    assert_eq!(v["to_PurchaseOrderItem"][0]["WBSElement"], "WBS-MOTOR-1");

    // POST A_SalesOrder without explicit SalesOrder ID -> auto-generates sequence ID.
    let auto_req = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "SalesOrganization": "US01",
                "SoldToParty": "CUST-AUTO",
                "TransactionCurrency": "USD",
                "Plant": "US-01",
                "to_Item": [{
                    "Material": "VT-MOTOR-200KW",
                    "RequestedQuantity": 2,
                    "UnitPrice": 3200.00
                }]
            })
            .to_string(),
        ))
        .expect("POST req");
    let resp = app.clone().oneshot(auto_req).await.expect("oneshot");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    let created: Value = serde_json::from_slice(&bytes).expect("json");
    let gen_id = created["SalesOrder"].as_str().expect("SalesOrder id");
    assert!(gen_id.starts_with("SO-"));
    assert_eq!(created["TotalNetAmount"], "6400.00");

    // Duplicate SalesOrder ID is rejected with 400 Bad Request.
    let dup_req = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "SalesOrder": gen_id,
                "SalesOrganization": "US01",
                "SoldToParty": "CUST-AUTO",
                "TransactionCurrency": "USD"
            })
            .to_string(),
        ))
        .expect("dup POST");
    let dup_resp = app.clone().oneshot(dup_req).await.expect("oneshot");
    assert_eq!(dup_resp.status(), StatusCode::BAD_REQUEST);
}

// ============================================================================
// Wave 8 Regression Tests: RT4-P0-01, RT4-P0-02, RT4-P0-04, RT4-P0-05,
//                          RT4-P1-02, RT4-P1-03, RT4-P1-04
// ============================================================================

#[tokio::test]
async fn rt4_p0_01_odata_filter_depth_and_length_limits_prevent_stack_overflow() {
    let app = odata_router(build_s4_dataset());

    // 1. 25,000 nested parentheses -> rejected cleanly with HTTP 400 (no SIGABRT stack overflow!).
    let deep_25k = format!(
        "{}Product eq 'A'{}",
        "(".repeat(25_000),
        ")".repeat(25_000)
    );
    let err = ODataQuery::parse(&format!("$filter={deep_25k}"))
        .expect_err("25,000 nested parens must fail");
    assert!(matches!(err, WireError::ODataQuery(_)));

    // 2. 50 nested parens (short string < length limit) -> rejected by depth limit (32) with HTTP 400.
    let deep_50 = format!("{}Product%20eq%20%27A%27{}", "(".repeat(50), ")".repeat(50));
    let (status, _, _) = send_get(
        &app,
        &format!("/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter={deep_50}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 3. 50 repeated `not ` prefixes -> rejected by depth limit with HTTP 400.
    let deep_not = format!("{}Product%20eq%20%27A%27", "not%20".repeat(50));
    let (status_not, _, _) = send_get(
        &app,
        &format!("/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter={deep_not}"),
    )
    .await;
    assert_eq!(status_not, StatusCode::BAD_REQUEST);

    // 4. 300 chained `or` clauses -> rejected by AST node/token cap.
    let wide_or = (0..300)
        .map(|i| format!("Product eq 'P{i}'"))
        .collect::<Vec<_>>()
        .join(" or ");
    let err_wide = ODataQuery::parse(&format!("$filter={wide_or}"))
        .expect_err("300-clause filter must exceed cap");
    assert!(matches!(err_wide, WireError::ODataQuery(_)));
}

#[test]
fn rt4_p0_02_and_p1_02_idoc_xml_depth_limit_and_truncation_rejection() {
    // RT4-P0-02: 25,000 nested <E1MARAM SEGMENT="1"> must fail cleanly without stack overflow on drop!
    let mut deep_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><MATMAS05><IDOC BEGIN="1"><EDI_DC40 SEGMENT="1"><TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000001</DOCNUM><IDOCTYP>MATMAS05</IDOCTYP><MESTYP>MATMAS</MESTYP><CREDAT>20260410</CREDAT></EDI_DC40>"#,
    );
    for _ in 0..25_000 {
        deep_xml.push_str(r#"<E1MARAM SEGMENT="1">"#);
    }
    for _ in 0..25_000 {
        deep_xml.push_str("</E1MARAM>");
    }
    deep_xml.push_str("</IDOC></MATMAS05>");
    let err = SapIdoc::parse_xml(&deep_xml).expect_err("deeply nested IDoc XML must be rejected");
    assert!(matches!(err, WireError::IdocParse(_)));

    // Also verify moderate nesting (20 levels > max 16) is rejected cleanly.
    let mut mod_deep = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><MATMAS05><IDOC BEGIN="1"><EDI_DC40 SEGMENT="1"><TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000002</DOCNUM><IDOCTYP>MATMAS05</IDOCTYP><MESTYP>MATMAS</MESTYP><CREDAT>20260410</CREDAT></EDI_DC40>"#,
    );
    for _ in 0..20 {
        mod_deep.push_str(r#"<E1MARAM SEGMENT="1">"#);
    }
    for _ in 0..20 {
        mod_deep.push_str("</E1MARAM>");
    }
    mod_deep.push_str("</IDOC></MATMAS05>");
    assert!(matches!(
        SapIdoc::parse_xml(&mod_deep),
        Err(WireError::IdocParse(_))
    ));

    // RT4-P1-02: Truncated INVOIC02 XML with second E1EDP01 cut off mid-tag MUST be rejected!
    let truncated_invoic02 = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM>
      <DOCNUM>0000000000400001</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <CREDAT>20260510</CREDAT>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <CURCY>USD</CURCY>
      <BELNR>INV-TRUNC-1</BELNR>
    </E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>1</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>100.00</VPREI>
      <E1EDP19 SEGMENT="1"><QUALF>001</QUALF><IDTNR>PART-1</IDTNR></E1EDP19>
    </E1EDP01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000020</POSEX>
      <MENGE>2</MENGE>
      <VPREI>9999.00"#;
    let err_trunc = SapIdoc::parse_xml(truncated_invoic02)
        .expect_err("truncated INVOIC02 XML must NOT be silently accepted");
    assert!(matches!(
        err_trunc,
        WireError::IdocParse(_) | WireError::Xml(_)
    ));

    // Unclosed <IDOC> / root tag also rejected.
    let unclosed_idoc = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM>
      <DOCNUM>0000000000400002</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <CREDAT>20260510</CREDAT>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>USD</CURCY><BELNR>INV-TRUNC-2</BELNR></E1EDK01>"#;
    assert!(SapIdoc::parse_xml(unclosed_idoc).is_err());
}

#[tokio::test]
async fn rt4_p0_04_odata_sales_order_overflow_returns_400_without_poisoning_rwlock() {
    let ds = Arc::new(ODataDataset::new());
    let app = odata_router(ds.clone());

    // 1. Multiplication overflow: 999999999999999999 * 999999999999999999 -> HTTP 400 (no panic!).
    let overflow_req = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "SalesOrganization": "US01",
                "SoldToParty": "CUST-DOS",
                "TransactionCurrency": "USD",
                "to_Item": [{
                    "Material": "MAT-1",
                    "RequestedQuantity": "999999999999999999",
                    "UnitPrice": "999999999999999999"
                }]
            })
            .to_string(),
        ))
        .expect("POST req");
    let resp = app.clone().oneshot(overflow_req).await.expect("oneshot");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 2. Rescale overflow on Decimal::MAX NetAmount -> HTTP 400 (no panic!).
    let rescale_req = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "SalesOrganization": "US01",
                "SoldToParty": "CUST-DOS",
                "TransactionCurrency": "USD",
                "to_Item": [{
                    "Material": "MAT-1",
                    "RequestedQuantity": "1",
                    "NetAmount": "79228162514264337593543950335"
                }]
            })
            .to_string(),
        ))
        .expect("POST req");
    let resp2 = app.clone().oneshot(rescale_req).await.expect("oneshot");
    assert_eq!(resp2.status(), StatusCode::BAD_REQUEST);

    // 3. Dataset RwLock MUST remain healthy: subsequent GET and valid POST both succeed!
    let (get_st, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
    )
    .await;
    assert_eq!(get_st, StatusCode::OK);

    let ok_req = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "SalesOrganization": "US01",
                "SoldToParty": "CUST-OK",
                "TransactionCurrency": "USD",
                "to_Item": [{
                    "Material": "MAT-1",
                    "RequestedQuantity": "2",
                    "UnitPrice": "50.00"
                }]
            })
            .to_string(),
        ))
        .expect("POST req");
    let ok_resp = app.clone().oneshot(ok_req).await.expect("oneshot");
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
    assert_eq!(ds.sales_order_count(), 1);
}

#[test]
fn rt4_p0_05_x12_856_and_810_hostile_input_no_panics() {
    let cfg = X12EnvelopeConfig::default();

    // (a) X12 856 with Item (I) HL before any Shipment (S) HL -> Err(X12Parse), no panic!
    let raw_i_first = X12Interchange::single_transaction(
        &cfg,
        "SH",
        "856",
        vec![
            bomcad_wire::X12Segment::new(
                "BSN",
                vec!["00".into(), "ASN-1".into(), "20260410".into(), "1200".into(), "0001".into()],
            ),
            bomcad_wire::X12Segment::new("HL", vec!["1".into(), "".into(), "I".into(), "0".into()]),
            bomcad_wire::X12Segment::new("LIN", vec!["1".into(), "BP".into(), "P1".into()]),
            bomcad_wire::X12Segment::new("SN1", vec!["1".into(), "1".into(), "EA".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let err_a = Edi856::parse(&raw_i_first).expect_err("I before S must return error, not panic");
    assert!(matches!(err_a, WireError::X12Parse(_)));

    // (b) X12 856 with duplicate Shipment (S) HL followed by P referencing stale Order -> Err(X12Parse), no panic!
    let raw_dup_s = X12Interchange::single_transaction(
        &cfg,
        "SH",
        "856",
        vec![
            bomcad_wire::X12Segment::new(
                "BSN",
                vec!["00".into(), "ASN-2".into(), "20260410".into(), "1200".into(), "0001".into()],
            ),
            bomcad_wire::X12Segment::new("HL", vec!["1".into(), "".into(), "S".into(), "1".into()]),
            bomcad_wire::X12Segment::new("HL", vec!["2".into(), "1".into(), "O".into(), "1".into()]),
            bomcad_wire::X12Segment::new("PRF", vec!["PO-1".into()]),
            bomcad_wire::X12Segment::new("HL", vec!["3".into(), "".into(), "S".into(), "1".into()]),
            bomcad_wire::X12Segment::new("HL", vec!["4".into(), "2".into(), "P".into(), "0".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let err_b = Edi856::parse(&raw_dup_s).expect_err("duplicate S HL must return error, not panic");
    assert!(matches!(err_b, WireError::X12Parse(_)));

    // (c) X12 810 with overflowing IT1 quantity * unit_price -> to_tax_invoice returns Err, no panic!
    let raw_810_overflow = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-OVF-1".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec![
                    "1".into(),
                    "999999999999999999".into(),
                    "EA".into(),
                    "999999999999999999".into(),
                    "".into(),
                    "BP".into(),
                    "P1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["100".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs) = Edi810::parse(&raw_810_overflow).expect("envelope parses");
    let err_c = docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect_err("810 line amount overflow must return error, not panic");
    assert!(matches!(err_c, WireError::X12Parse(_)));
}

#[tokio::test]
async fn rt4_p1_03_odata_unknown_filter_field_and_quoted_equals_key() {
    let ds = build_s4_dataset();
    ds.add_product(bomcad_wire::ProductEntity {
        product: "A=B".to_string(),
        product_type: "HALB".to_string(),
        base_unit: "EA".to_string(),
        product_description: "Equals-Key Part".to_string(),
        gross_weight: dec("1.0"),
        weight_unit: "KG".to_string(),
        plant: "US-01".to_string(),
        mrp_type: "PD".to_string(),
        planned_delivery_days: 5,
        safety_stock_qty: dec("2"),
        is_phantom: false,
        to_plant: vec![],
    });
    let app = odata_router(ds);

    // (a) Unknown $filter fields MUST return 400 Bad Request (never silently match 100% of rows!).
    let (st1, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=TotallyFakeField%20ne%20%27foo%27",
    )
    .await;
    assert_eq!(st1, StatusCode::BAD_REQUEST);

    let (st2, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=TotallyFakeField%20eq%20null",
    )
    .await;
    assert_eq!(st2, StatusCode::BAD_REQUEST);

    // (b) Quoted entity key containing '=' resolves cleanly for both positional and named forms!
    let (st3, _, body3) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product('A=B')",
    )
    .await;
    assert_eq!(st3, StatusCode::OK, "A_Product('A=B') failed: {body3}");
    let v3: Value = serde_json::from_str(&body3).unwrap();
    assert_eq!(v3["Product"], "A=B");

    let (st4, _, body4) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product(Product='A=B')",
    )
    .await;
    assert_eq!(st4, StatusCode::OK, "A_Product(Product='A=B') failed: {body4}");
    let v4: Value = serde_json::from_str(&body4).unwrap();
    assert_eq!(v4["Product"], "A=B");
}

#[test]
fn rt4_p1_04_x12_810_multi_txi_empty_ids_negative_lines_and_empty_segments() {
    let cfg = X12EnvelopeConfig::default();

    // 1. Valid multi-TXI line (VA 100.00 @ 10% + ST 50.00 @ 5% = 150.00 tax on 1000.00 line, TDS=1150.00)
    //    MUST aggregate ALL line-level TXI taxes and reconcile cleanly!
    let multi_txi_wire = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-MULTI-TAX-1".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "10".into(), "EA".into(), "100.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "100.00".into(), "10".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["ST".into(), "50.00".into(), "5".into()]),
            bomcad_wire::X12Segment::new("TDS", vec!["115000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs) = Edi810::parse(&multi_txi_wire).expect("multi-TXI 810 parses");
    let tax_inv = docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("multi-TXI 810 reconciles all line taxes");
    assert_eq!(tax_inv.subtotal, dec("1000.00"));
    assert_eq!(tax_inv.tax_total, dec("150.00"));
    assert_eq!(tax_inv.lines[0].tax_amount, dec("150.00"));
    assert_eq!(tax_inv.lines[0].tax_rate, dec("0.15"));
    assert_eq!(tax_inv.grand_total, dec("1150.00"));

    // 2. Consecutive empty segments `~~~` MUST be rejected by envelope parser!
    let with_empty_segs = multi_txi_wire.replace("TDS*115000~", "TDS*115000~~~");
    let err_empty = Edi810::parse(&with_empty_segs).expect_err("empty ~~~ segments must be rejected");
    assert!(matches!(err_empty, WireError::X12Envelope(_)));

    // 3. Empty document IDs (BIG02, BAK03, BSN02) MUST be rejected!
    let empty_big02 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "1".into(), "EA".into(), "10.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["1000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi810::parse(&empty_big02), Err(WireError::X12Parse(_))));

    let empty_bak03 = X12Interchange::single_transaction(
        &cfg,
        "PR",
        "855",
        vec![bomcad_wire::X12Segment::new(
            "BAK",
            vec!["00".into(), "AD".into(), "".into(), "20260410".into()],
        )],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi855::parse(&empty_bak03), Err(WireError::X12Parse(_))));

    let empty_bsn02 = X12Interchange::single_transaction(
        &cfg,
        "SH",
        "856",
        vec![
            bomcad_wire::X12Segment::new(
                "BSN",
                vec!["00".into(), "".into(), "20260410".into(), "1200".into(), "0001".into()],
            ),
            bomcad_wire::X12Segment::new("HL", vec!["1".into(), "".into(), "S".into(), "0".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi856::parse(&empty_bsn02), Err(WireError::X12Parse(_))));

    // 4. Negative or zero quantity/unit price on standard 810 invoice MUST be rejected!
    let zero_qty_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-NEG-1".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "0".into(), "EA".into(), "10.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["0".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi810::parse(&zero_qty_810), Err(WireError::X12Parse(_))));

    let neg_price_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-NEG-2".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "2".into(), "EA".into(), "-10.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["-2000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi810::parse(&neg_price_810), Err(WireError::X12Parse(_))));
}

#[test]
fn rt4_p2_p0_03_x12_810_itd07_net_days_overflow_rejected_without_panic() {
    let cfg = X12EnvelopeConfig::default();
    let hostile_itd = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec![
                    "20260410".into(),
                    "INV-ITD-OVERFLOW".into(),
                    "20260401".into(),
                    "PO-1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new(
                "ITD",
                vec![
                    "01".into(),
                    "3".into(),
                    "".into(),
                    "".into(),
                    "".into(),
                    "".into(),
                    "999999999".into(),
                ],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec![
                    "1".into(),
                    "1".into(),
                    "EA".into(),
                    "10.00".into(),
                    "".into(),
                    "BP".into(),
                    "PART-1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["1000".into()]),
        ],
    )
    .serialize()
    .unwrap();

    assert!(
        matches!(Edi810::parse(&hostile_itd), Err(WireError::X12Parse(_))),
        "hostile ITD07=999999999 must be rejected during Edi810::parse"
    );

    // Even a programmatically constructed Edi810 with huge net_days must not panic in to_tax_invoice!
    let valid_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec![
                    "20260410".into(),
                    "INV-ITD-PROG".into(),
                    "20260401".into(),
                    "PO-1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec![
                    "1".into(),
                    "1".into(),
                    "EA".into(),
                    "10.00".into(),
                    "".into(),
                    "BP".into(),
                    "PART-1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["1000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, mut docs) = Edi810::parse(&valid_810).unwrap();
    let mut doc = docs.pop().unwrap();
    doc.due_date = None;
    doc.net_days = Some(999_999_999);
    assert!(
        matches!(
            doc.to_tax_invoice(CompanyCode::new("US01")),
            Err(WireError::X12Parse(_))
        ),
        "programmatic net_days overflow must return WireError::X12Parse, never panic"
    );
}

#[test]
fn rt4_p2_p0_04_wire_decimal_division_and_n2_formatting_never_panic() {
    let cfg = X12EnvelopeConfig::default();

    // 1. X12 810 TXI division overflow: line_total=0.01, TXI=10^27 -> Err(X12Parse), no panic!
    let hostile_x12 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec![
                    "20260410".into(),
                    "INV-DIV-OVF".into(),
                    "20260401".into(),
                    "PO-1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec![
                    "1".into(),
                    "0.01".into(),
                    "EA".into(),
                    "1".into(),
                    "".into(),
                    "BP".into(),
                    "PART-1".into(),
                ],
            ),
            bomcad_wire::X12Segment::new(
                "TXI",
                vec!["VA".into(), "1000000000000000000000000000".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["1000000000000000000000000000.01".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs) = Edi810::parse(&hostile_x12).unwrap();
    assert!(
        matches!(
            docs[0].to_tax_invoice(CompanyCode::new("US01")),
            Err(WireError::X12Parse(_))
        ),
        "hostile X12 810 TXI division overflow must return Err(X12Parse)"
    );

    // 1b. format_x12_n2 with Decimal::MAX must not panic during Edi810 serialization!
    let mut max_doc = docs[0].clone();
    max_doc.total_amount = Decimal::MAX;
    let segs = max_doc.to_segments();
    assert!(segs.iter().any(|s| s.id == "TDS"));

    // 2. SAP IDoc INVOIC02 XML with VPREI=10^27 / PEINH=0.000001 -> Err(IdocParse), no panic!
    let hostile_invoic02 = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM>
      <MANDT>100</MANDT>
      <DOCNUM>0000000000999001</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <CREDAT>20260410</CREDAT>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <BSART>INVO</BSART>
      <CURCY>USD</CURCY>
      <BELNR>INV-IDOC-OVF</BELNR>
    </E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>1</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>1000000000000000000000000000</VPREI>
      <PEINH>0.000001</PEINH>
      <E1EDP19 SEGMENT="1">
        <QUALF>001</QUALF>
        <IDTNR>PART-1</IDTNR>
        <KTEXT>Part 1</KTEXT>
      </E1EDP19>
    </E1EDP01>
  </IDOC>
</INVOIC02>"#;
    let inv_idoc = Invoic02Idoc::parse_xml(hostile_invoic02).unwrap();
    assert!(
        matches!(
            inv_idoc.to_tax_invoice(CompanyCode::new("US01")),
            Err(WireError::IdocParse(_))
        ),
        "INVOIC02 VPREI/PEINH overflow must return Err(IdocParse)"
    );

    // 3. SAP IDoc ORDERS05 XML with VPREI=10^27 / PEINH=0.000001 -> Err(IdocParse) on both PO & SO!
    let hostile_orders05 = r#"<?xml version="1.0" encoding="UTF-8"?>
<ORDERS05>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM>
      <MANDT>100</MANDT>
      <DOCNUM>0000000000999002</DOCNUM>
      <IDOCTYP>ORDERS05</IDOCTYP>
      <MESTYP>ORDERS</MESTYP>
      <CREDAT>20260410</CREDAT>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <CURCY>USD</CURCY>
      <BELNR>ORD-OVF-1</BELNR>
    </E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>1</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>1000000000000000000000000000</VPREI>
      <PEINH>0.000001</PEINH>
      <E1EDP19 SEGMENT="1">
        <QUALF>001</QUALF>
        <IDTNR>PART-1</IDTNR>
        <KTEXT>Part 1</KTEXT>
      </E1EDP19>
    </E1EDP01>
  </IDOC>
</ORDERS05>"#;
    let ord_idoc = Orders05Idoc::parse_xml(hostile_orders05).unwrap();
    let store = InMemoryEventStore::new();
    let admin = Actor::system_admin("wire-test");
    let po_defaults = PoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-1"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
    };
    let so_defaults = SoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: CustomerId::new("C-1"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
    };
    assert!(matches!(
        ord_idoc.to_purchase_order(&po_defaults, &admin, &store, "wire"),
        Err(WireError::IdocParse(_))
    ));
    assert!(matches!(
        ord_idoc.to_sales_order(&so_defaults, &admin, &store, "wire"),
        Err(WireError::IdocParse(_))
    ));
}

#[test]
fn rt4_p2_p1_01_x12_810_big07_cn_produces_credit_note_consistently() {
    let cfg = X12EnvelopeConfig::default();
    for code in ["CN", "cn", "CR", "cr"] {
        let raw = X12Interchange::single_transaction(
            &cfg,
            "IN",
            "810",
            vec![
                bomcad_wire::X12Segment::new(
                    "BIG",
                    vec![
                        "20260410".into(),
                        format!("INV-{code}-1"),
                        "20260401".into(),
                        "PO-1".into(),
                        "".into(),
                        "".into(),
                        code.into(),
                    ],
                ),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec![
                        "1".into(),
                        "-5".into(),
                        "EA".into(),
                        "100".into(),
                        "".into(),
                        "BP".into(),
                        "PART-1".into(),
                    ],
                ),
                bomcad_wire::X12Segment::new("TDS", vec!["-50000".into()]),
            ],
        )
        .serialize()
        .unwrap();

        let (_, docs) = Edi810::parse(&raw).unwrap();
        let inv = docs[0].to_tax_invoice(CompanyCode::new("US01")).unwrap();
        assert_eq!(
            inv.kind,
            InvoiceKind::CreditNote,
            "BIG07='{code}' must consistently classify as InvoiceKind::CreditNote"
        );
        assert_eq!(inv.lines[0].quantity, dec("-5"));
        assert_eq!(inv.grand_total, dec("-500.00"));
    }
}

#[test]
fn rt4_p2_p1_02_idoc_invoic02_rejects_negative_standard_lines_and_tax_overflow() {
    // 1. Standard invoice (BSART=INVO) with negative MENGE/VPREI MUST be rejected!
    let neg_invoic02 = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM>
      <MANDT>100</MANDT>
      <DOCNUM>0000000000999010</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <CREDAT>20260410</CREDAT>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <BSART>INVO</BSART>
      <CURCY>USD</CURCY>
      <BELNR>INV-NEG-STD</BELNR>
    </E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>-5</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>-100</VPREI>
      <PEINH>1</PEINH>
      <E1EDP19 SEGMENT="1">
        <QUALF>001</QUALF>
        <IDTNR>PART-1</IDTNR>
        <KTEXT>Part 1</KTEXT>
      </E1EDP19>
    </E1EDP01>
  </IDOC>
</INVOIC02>"#;
    let doc_neg = Invoic02Idoc::parse_xml(neg_invoic02).unwrap();
    assert!(
        matches!(
            doc_neg.to_tax_invoice(CompanyCode::new("US01")),
            Err(WireError::IdocParse(_))
        ),
        "standard INVOIC02 with negative MENGE/VPREI must be rejected"
    );

    // 2. Positive standard invoice whose E1EDP04 line taxes overflow Decimal::MAX MUST return Err (never 0)!
    let ovf_tax_invoic02 = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM>
      <MANDT>100</MANDT>
      <DOCNUM>0000000000999011</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <CREDAT>20260410</CREDAT>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <BSART>INVO</BSART>
      <CURCY>USD</CURCY>
      <BELNR>INV-TAX-OVF</BELNR>
    </E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>5</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>100</VPREI>
      <PEINH>1</PEINH>
      <E1EDP04 SEGMENT="1">
        <MWSKZ>S</MWSKZ>
        <MSATZ>19</MSATZ>
        <MWSBT>79228162514264337593543950335</MWSBT>
      </E1EDP04>
      <E1EDP04 SEGMENT="1">
        <MWSKZ>S</MWSKZ>
        <MSATZ>19</MSATZ>
        <MWSBT>79228162514264337593543950335</MWSBT>
      </E1EDP04>
      <E1EDP19 SEGMENT="1">
        <QUALF>001</QUALF>
        <IDTNR>PART-1</IDTNR>
        <KTEXT>Part 1</KTEXT>
      </E1EDP19>
    </E1EDP01>
  </IDOC>
</INVOIC02>"#;
    let doc_ovf = Invoic02Idoc::parse_xml(ovf_tax_invoic02).unwrap();
    assert!(
        matches!(
            doc_ovf.to_tax_invoice(CompanyCode::new("US01")),
            Err(WireError::IdocParse(_))
        ),
        "overflowing E1EDP04 MWSBT sum must return Err(IdocParse), never silently zero line_tax"
    );
}

#[tokio::test]
async fn rt4_p2_p1_03_odata_total_order_schema_validation_and_sales_order_amounts() {
    // 1. Strict total order on 256 mixed numeric/alphanumeric Product values cycling ["2", "10", "1a"]!
    let cycle = ["2", "10", "1a"];
    let products: Vec<bomcad_wire::ProductEntity> = (0..256)
        .map(|i| bomcad_wire::ProductEntity {
            product: cycle[i % 3].to_string(),
            product_type: "FERT".into(),
            base_unit: "EA".into(),
            product_description: format!("Item {i}"),
            gross_weight: dec("1.0"),
            weight_unit: "KG".into(),
            plant: "US-01".into(),
            mrp_type: "PD".into(),
            planned_delivery_days: 5,
            safety_stock_qty: Decimal::ZERO,
            is_phantom: false,
            to_plant: vec![],
        })
        .collect();
    let q = ODataQuery::parse("$orderby=Product").unwrap();
    let (total, sorted) = q.apply(&products, &["to_Plant"]).unwrap();
    assert_eq!(total, 256);
    let ordered_keys: Vec<&str> = sorted
        .iter()
        .map(|v| v["Product"].as_str().unwrap())
        .collect();
    // Numeric rank ("2" < "10") precedes non-numeric String rank ("1a"), strictly monotonic!
    let rank = |s: &str| match s {
        "2" => 0u8,
        "10" => 1u8,
        "1a" => 2u8,
        _ => unreachable!(),
    };
    assert!(
        ordered_keys.windows(2).all(|w| rank(w[0]) <= rank(w[1])),
        "OData $orderby must be strictly sorted across all 256 items, got {:?}",
        &ordered_keys[..12]
    );
    assert_eq!(ordered_keys.first(), Some(&"2"));
    assert_eq!(ordered_keys.last(), Some(&"1a"));

    // 2. Unknown $orderby and $select fields MUST return HTTP 400 Bad Request!
    let app = odata_router(build_s4_dataset());
    let (st_ord, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$orderby=NoSuchField",
    )
    .await;
    assert_eq!(st_ord, StatusCode::BAD_REQUEST);

    let (st_sel, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$select=NoSuchField",
    )
    .await;
    assert_eq!(st_sel, StatusCode::BAD_REQUEST);

    // 3. POST A_SalesOrder MUST reject negative NetAmount, negative UnitPrice, negative TotalNetAmount,
    //    and mismatched TotalNetAmount vs sum(to_Item[*].NetAmount)!
    for bad_body in [
        json!({
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-BAD-1",
            "TransactionCurrency": "USD",
            "TotalNetAmount": "-99999.99",
            "to_Item": [{
                "Material": "MAT-1",
                "RequestedQuantity": "1",
                "NetAmount": "-500.00"
            }]
        }),
        json!({
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-BAD-2",
            "TransactionCurrency": "USD",
            "to_Item": [{
                "Material": "MAT-1",
                "RequestedQuantity": "2",
                "UnitPrice": "-25.00"
            }]
        }),
        json!({
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-BAD-3",
            "TransactionCurrency": "USD",
            "TotalNetAmount": "9999.00",
            "to_Item": [{
                "Material": "MAT-1",
                "RequestedQuantity": "2",
                "UnitPrice": "50.00"
            }]
        }),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
            .header("content-type", "application/json")
            .body(Body::from(bad_body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "invalid POST A_SalesOrder payload must return 400: {bad_body}"
        );
    }
}

#[test]
fn regression_rt4_p3_p0_05_odata_from_s4_extract_handles_decimal_overflow_without_panic() {
    use bomcad_erp_core::ErpOrigin;
    use bomcad_sap_bridge::{EkkoRow, EkpoRow, S4Extract, VbakRow, VbapRow};

    let mut ext = S4Extract::new(ErpOrigin::SapS4Hana)
        .with_company("US01", Currency::USD)
        .with_plant("US-01", "US01");
    ext.ekko.push(EkkoRow {
        ebeln: "4500099999".into(),
        bukrs: "US01".into(),
        lifnr: "V-OVF".into(),
        waers: "USD".into(),
        bedat: Some(d(2026, 4, 15)),
    });
    ext.ekpo.push(EkpoRow {
        ebeln: "4500099999".into(),
        ebelp: "00010".into(),
        matnr: "MAT-OVF".into(),
        werks: "US-01".into(),
        menge: Decimal::MAX,
        meins: "EA".into(),
        netpr: dec("2"),
        knttp: String::new(),
        ps_psp_pnr: String::new(),
    });
    ext.vbak.push(VbakRow {
        vbeln: "SO-OVF-1".into(),
        vkorg: "US01".into(),
        kunnr: "CUST-OVF".into(),
        bstnk: String::new(),
        audat: Some(d(2026, 4, 15)),
        vdatu: Some(d(2026, 4, 20)),
        waerk: "USD".into(),
    });
    ext.vbap.push(VbapRow {
        vbeln: "SO-OVF-1".into(),
        posnr: "000010".into(),
        matnr: "MAT-OVF".into(),
        werks: "US-01".into(),
        kwmeng: dec("1"),
        netwr: Decimal::MAX,
        bstnk: String::new(),
        vrkme: "EA".into(),
    });
    ext.vbap.push(VbapRow {
        vbeln: "SO-OVF-1".into(),
        posnr: "000020".into(),
        matnr: "MAT-OVF".into(),
        werks: "US-01".into(),
        kwmeng: dec("1"),
        netwr: Decimal::ONE,
        bstnk: String::new(),
        vrkme: "EA".into(),
    });

    // Infallible hydration saturates cleanly instead of panicking server startup.
    let ds = ODataDataset::from_s4_extract(&ext);
    assert_eq!(ds.sales_order_count(), 1);

    // Strict fallible hydration returns structured WireError::ODataValidation instead of panicking.
    let err = ODataDataset::try_from_s4_extract(&ext)
        .expect_err("try_from_s4_extract must reject VBAP/EKPO decimal overflow");
    assert!(matches!(err, WireError::ODataValidation(_)), "{err:?}");
}

#[test]
fn regression_rt4_p3_p1_01_idoc_invoic02_zero_unit_price_reconciles_line_total() {
    // Standard invoice with MENGE=1, VPREI=0, NETWR=50000.00, E1EDS01(011)=50000.00 MUST be rejected!
    let forged_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40>
      <DOCNUM>0000000000999001</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <SNDPRN>VENDOR-ZERO-PRICE</SNDPRN>
      <RCVPRN>US01</RCVPRN>
      <CREDAT>20260415</CREDAT>
      <CRETIM>120000</CRETIM>
    </EDI_DC40>
    <E1EDK01>
      <CURCY>USD</CURCY>
      <BELNR>INV-ZERO-PRICE-01</BELNR>
    </E1EDK01>
    <E1EDK03>
      <IDDAT>012</IDDAT>
      <DATUM>20260415</DATUM>
    </E1EDK03>
    <E1EDKA1>
      <PARVW>RS</PARVW>
      <NAME1>Hostile Supplier LLC</NAME1>
      <LAND1>US</LAND1>
    </E1EDKA1>
    <E1EDKA1>
      <PARVW>RE</PARVW>
      <NAME1>BOMCAD US Inc</NAME1>
      <LAND1>US</LAND1>
    </E1EDKA1>
    <E1EDP01>
      <POSEX>00010</POSEX>
      <MENGE>1</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>0</VPREI>
      <PEINH>1</PEINH>
      <NETWR>50000.00</NETWR>
      <E1EDP19>
        <QUALF>001</QUALF>
        <IDTNR>PART-ZERO-PRICE</IDTNR>
        <KTEXT>Free item with inflated NETWR</KTEXT>
      </E1EDP19>
    </E1EDP01>
    <E1EDS01>
      <SUMID>011</SUMID>
      <SUMME>50000.00</SUMME>
    </E1EDS01>
  </IDOC>
</INVOIC02>"#;

    let idoc = Invoic02Idoc::parse_xml(forged_xml).expect("XML parses");
    let err = idoc
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect_err("VPREI=0 with NETWR=50000.00 must be rejected by line-math reconciliation");
    assert!(matches!(err, WireError::IdocParse(_)), "{err:?}");

    // Legitimate free-of-charge line (VPREI=0, NETWR=0, SUMME=0) still passes cleanly.
    let foc_xml = forged_xml
        .replace("<NETWR>50000.00</NETWR>", "<NETWR>0.00</NETWR>")
        .replace("<SUMME>50000.00</SUMME>", "<SUMME>0.00</SUMME>");
    let foc_idoc = Invoic02Idoc::parse_xml(&foc_xml).expect("FOC XML parses");
    let foc_inv = foc_idoc
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("free-of-charge line with VPREI=0 and NETWR=0 must succeed");
    assert_eq!(foc_inv.lines[0].line_total, Decimal::ZERO);
    assert_eq!(foc_inv.grand_total, Decimal::ZERO);
}

#[test]
fn regression_rt4_p3_p1_02_x12_810_rejects_line_vs_summary_txi_tax_and_withholding_mismatch() {
    let cfg = X12EnvelopeConfig::default();

    // 1) Line TXI*VA*190.00*19 vs Summary TXI*VA*50.00*5 with TDS*105000 -> MUST be rejected!
    let desync_tax_wire = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-TAX-DESYNC".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "10".into(), "EA".into(), "100.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "190.00".into(), "19".into()]),
            bomcad_wire::X12Segment::new("TDS", vec!["105000".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "50.00".into(), "5".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs) = Edi810::parse(&desync_tax_wire).expect("810 parses");
    let err_tax = docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect_err("conflicting line TXI (190.00) vs summary TXI (50.00) must fail");
    assert!(matches!(err_tax, WireError::X12Parse(_)), "{err_tax:?}");

    // 2) Line TXI*WT*100.00 vs Summary TXI*WT*20.00 -> MUST be rejected!
    let desync_wh_wire = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-WH-DESYNC".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "10".into(), "EA".into(), "100.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "160.00".into(), "16".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["WT".into(), "100.00".into(), "10".into()]),
            bomcad_wire::X12Segment::new("TDS", vec!["114000".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "160.00".into(), "16".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["WT".into(), "20.00".into(), "2".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, wh_docs) = Edi810::parse(&desync_wh_wire).expect("810 parses");
    let err_wh = wh_docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect_err("conflicting line TXI*WT (100.00) vs summary TXI*WT (20.00) must fail");
    assert!(matches!(err_wh, WireError::X12Parse(_)), "{err_wh:?}");

    // 3) Matching line TXI (190.00) and summary TXI (190.00) reconciles cleanly!
    let matching_wire = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260410".into(), "INV-TAX-MATCH".into(), "20260401".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "10".into(), "EA".into(), "100.00".into(), "".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "190.00".into(), "19".into()]),
            bomcad_wire::X12Segment::new("TDS", vec!["119000".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "190.00".into(), "19".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, ok_docs) = Edi810::parse(&matching_wire).expect("810 parses");
    let ok_inv = ok_docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("matching line and summary TXI must succeed");
    assert_eq!(ok_inv.tax_total, dec("190.00"));
    assert_eq!(ok_inv.grand_total, dec("1190.00"));
}

#[tokio::test]
async fn regression_rt4_p3_p1_03_odata_post_sales_order_auto_id_never_collides_with_explicit() {
    let ds = Arc::new(ODataDataset::new());
    let app = odata_router(ds);

    // 1) POST explicit "SalesOrder": "SO-100001" -> 201 Created.
    let body1 = json!({
        "SalesOrder": "SO-100001",
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-A",
        "TransactionCurrency": "USD",
        "to_Item": [{
            "Material": "MAT-1",
            "RequestedQuantity": "1",
            "UnitPrice": "100.00"
        }]
    });
    let req1 = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(body1.to_string()))
        .unwrap();
    let resp1 = app.clone().oneshot(req1).await.unwrap();
    assert_eq!(resp1.status(), StatusCode::CREATED);

    // 2) POST whitespace-padded duplicate " SO-100001 " -> 400 Bad Request!
    let body_dup = json!({
        "SalesOrder": "  SO-100001  ",
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-DUP",
        "TransactionCurrency": "USD",
        "to_Item": [{
            "Material": "MAT-1",
            "RequestedQuantity": "1",
            "UnitPrice": "100.00"
        }]
    });
    let req_dup = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(body_dup.to_string()))
        .unwrap();
    let resp_dup = app.clone().oneshot(req_dup).await.unwrap();
    assert_eq!(resp_dup.status(), StatusCode::BAD_REQUEST);

    // 3) POST omitting "SalesOrder" -> MUST NOT collide with "SO-100001", must generate unique ID!
    let body2 = json!({
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-B",
        "TransactionCurrency": "USD",
        "to_Item": [{
            "Material": "MAT-2",
            "RequestedQuantity": "2",
            "UnitPrice": "50.00"
        }]
    });
    let req2 = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(body2.to_string()))
        .unwrap();
    let resp2 = app.clone().oneshot(req2).await.unwrap();
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let bytes2 = axum::body::to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let v2: Value = serde_json::from_slice(&bytes2).unwrap();
    let auto_id = v2["SalesOrder"].as_str().expect("SalesOrder string");
    assert_ne!(
        auto_id, "SO-100001",
        "auto-generated SalesOrder ID must never collide with existing explicit key"
    );
    assert_eq!(auto_id, "SO-100002");

    // 4) Both distinct keys resolve unambiguously via GET entity by key!
    let (st_list, _, list_body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    let list_val: Value = serde_json::from_str(&list_body).unwrap();
    let rows = list_val["value"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let ids: std::collections::BTreeSet<&str> = rows
        .iter()
        .map(|r| r["SalesOrder"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "all SalesOrder primary keys must be strictly unique");
}

#[test]
fn regression_rt4_p1_02_idoc_invoic02_reconciliation_multitax_negative_nested_and_whitespace() {
    let co = CompanyCode::new("US01");

    // 1a. Multi-tax CGST 9% + SGST 9% sums to tax_rate=0.18 when summaries match!
    let valid_multitax_flat = "\
EDI_DC40|DOCNUM=0000000000010001|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-IN|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-MT-01|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDK04|MWSKZ=CGST|MSATZ=9|MWSBT=9.00
E1EDK04|MWSKZ=SGST|MSATZ=9|MWSBT=9.00
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=PART-IN-1|KTEXT=Bearing Housing
E1EDP04|MWSKZ=CGST|MSATZ=9|MWSBT=9.00
E1EDP04|MWSKZ=SGST|MSATZ=9|MWSBT=9.00
E1EDS01|SUMID=010|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=005|SUMME=18.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=118.00|SUNIT=USD
";
    let parsed_ok = match SapIdoc::parse_auto(valid_multitax_flat).unwrap() {
        SapIdoc::Invoic02(inv) => inv.to_tax_invoice(co.clone()).unwrap(),
        other => panic!("expected Invoic02, got {other:?}"),
    };
    assert_eq!(parsed_ok.subtotal, dec("100.00"));
    assert_eq!(parsed_ok.tax_total, dec("18.00"));
    assert_eq!(parsed_ok.lines[0].tax_rate, dec("0.18"));

    // 1b. Contradictory E1EDS01(010), E1EDK04, and E1EDS01(005) MUST each be rejected!
    let bad_s10 = valid_multitax_flat.replace("SUMID=010|SUMME=100.00", "SUMID=010|SUMME=999999.00");
    let SapIdoc::Invoic02(inv_s10) = SapIdoc::parse_auto(&bad_s10).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(inv_s10.to_tax_invoice(co.clone()).is_err(), "mismatched E1EDS01(010) must fail");

    let bad_k04 = valid_multitax_flat.replace("E1EDK04|MWSKZ=CGST|MSATZ=9|MWSBT=9.00", "E1EDK04|MWSKZ=CGST|MSATZ=9|MWSBT=999.00");
    let SapIdoc::Invoic02(inv_k04) = SapIdoc::parse_auto(&bad_k04).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(inv_k04.to_tax_invoice(co.clone()).is_err(), "mismatched E1EDK04 must fail");

    let bad_s05 = valid_multitax_flat.replace("SUMID=005|SUMME=18.00", "SUMID=005|SUMME=500.00");
    let SapIdoc::Invoic02(inv_s05) = SapIdoc::parse_auto(&bad_s05).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(inv_s05.to_tax_invoice(co.clone()).is_err(), "mismatched E1EDS01(005) must fail");

    // 1c. Header-only multi-tax E1EDK04 (CGST 9% + SGST 9%) also sums to tax_rate=0.18.
    let header_only_multitax = "\
EDI_DC40|DOCNUM=0000000000010002|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-IN|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-MT-02|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDK04|MWSKZ=CGST|MSATZ=9|MWSBT=9.00
E1EDK04|MWSKZ=SGST|MSATZ=9|MWSBT=9.00
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=PART-IN-1|KTEXT=Bearing Housing
E1EDS01|SUMID=010|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=005|SUMME=18.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=118.00|SUNIT=USD
";
    let SapIdoc::Invoic02(inv_hdr) = SapIdoc::parse_auto(header_only_multitax).unwrap() else {
        panic!("expected Invoic02");
    };
    let hdr_tax = inv_hdr.to_tax_invoice(co.clone()).unwrap();
    assert_eq!(hdr_tax.lines[0].tax_rate, dec("0.18"));

    // 2. Standard INVO with negative MWSBT=-200.00 MUST be rejected!
    let neg_tax_flat = "\
EDI_DC40|DOCNUM=0000000000010003|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-NEG|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-NEG-01|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=PART-NEG|KTEXT=Widget
E1EDP04|MWSKZ=S|MSATZ=10|MWSBT=-200.00
E1EDS01|SUMID=010|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=005|SUMME=-200.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=-100.00|SUNIT=USD
";
    let SapIdoc::Invoic02(inv_neg) = SapIdoc::parse_auto(neg_tax_flat).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(
        inv_neg.to_tax_invoice(co.clone()).is_err(),
        "negative tax on standard INVO invoice must fail"
    );

    // 3. XML INVOIC02 with nested <IDOC></IDOC> before <E1EDP01> MUST be rejected (never silently drop lines)!
    let nested_idoc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <DOCNUM>0000000000010004</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <SNDPRN>VENDOR-NEST</SNDPRN>
      <RCVPRN>US01</RCVPRN>
      <CREDAT>20260415</CREDAT>
      <CRETIM>120000</CRETIM>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <CURCY>USD</CURCY>
      <BELNR>INV-NEST-01</BELNR>
      <BSART>INVO</BSART>
    </E1EDK01>
    <IDOC></IDOC>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>1</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>100.00</VPREI>
      <NETWR>100.00</NETWR>
      <E1EDP19 SEGMENT="1">
        <QUALF>001</QUALF>
        <IDTNR>PART-DROP</IDTNR>
        <KTEXT>Dropped Line</KTEXT>
      </E1EDP19>
    </E1EDP01>
  </IDOC>
</INVOIC02>"#;
    assert!(
        SapIdoc::parse_auto(nested_idoc_xml).is_err(),
        "nested <IDOC> inside <IDOC> must be rejected"
    );

    // 4. Flat-file with whitespace-only DOCNUM='   ' and BELNR='   ' MUST be rejected!
    let ws_id_flat = "\
EDI_DC40|DOCNUM=   |IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-WS|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=   |BSART=INVO
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=PART-WS|KTEXT=Widget
";
    assert!(
        SapIdoc::parse_auto(ws_id_flat).is_err(),
        "whitespace-only DOCNUM/BELNR must be rejected by RawSegment::req"
    );
}

#[test]
fn regression_rt4_p1_03_x12_810_rejects_negative_standard_tax_and_zero_line_invoices() {
    let co = CompanyCode::new("US01");

    // 1. Standard DI 810 with negative line TXI tax (-150.00, -150%) and TDS*-5000~ MUST be rejected.
    let neg_tax_810 = "\
ISA*00*          *00*          *ZZ*VENDOR01       *ZZ*BOMCAD01       *260415*1200*U*00401*000000101*0*P*>~\
GS*IN*VENDOR01*BOMCAD01*20260415*1200*101*X*004010~\
ST*810*0001~\
BIG*20260415*INV-NEG-810*20260401*PO-NEG-1***DI~\
CUR*SE*USD~\
N1*SE*Bad Vendor*92*V-NEG~\
N1*BY*VoltTrack US*92*US01~\
IT1*1*1*EA*100.00*PE*BP*PART-1~\
PID*F****Widget~\
TXI*TX*-150.00*-150~\
TDS*-5000~\
CTT*1~\
SE*11*0001~\
GE*1*101~\
IEA*1*000000101~";
    let (_, invs_neg) = Edi810::parse(neg_tax_810).expect("syntactic parse succeeds");
    assert!(
        invs_neg[0].to_tax_invoice(co.clone()).is_err(),
        "standard 810 with negative line TXI tax and negative grand total must fail"
    );

    // 1b. Standard DI 810 with negative summary TXI tax MUST also be rejected.
    let neg_sum_tax_810 = "\
ISA*00*          *00*          *ZZ*VENDOR01       *ZZ*BOMCAD01       *260415*1200*U*00401*000000102*0*P*>~\
GS*IN*VENDOR01*BOMCAD01*20260415*1200*102*X*004010~\
ST*810*0001~\
BIG*20260415*INV-NEG-SUM*20260401*PO-NEG-2***DI~\
CUR*SE*USD~\
N1*SE*Bad Vendor*92*V-NEG~\
N1*BY*VoltTrack US*92*US01~\
IT1*1*1*EA*100.00*PE*BP*PART-1~\
PID*F****Widget~\
TDS*-5000~\
TXI*TX*-150.00*-150~\
CTT*1~\
SE*11*0001~\
GE*1*102~\
IEA*1*000000102~";
    let (_, invs_neg_sum) = Edi810::parse(neg_sum_tax_810).expect("syntactic parse succeeds");
    assert!(
        invs_neg_sum[0].to_tax_invoice(co.clone()).is_err(),
        "standard 810 with negative summary TXI tax must fail"
    );

    // 2. Zero-line 810 with TDS*0~ and no IT1 segments MUST be rejected.
    let zero_line_810 = "\
ISA*00*          *00*          *ZZ*VENDOR01       *ZZ*BOMCAD01       *260415*1200*U*00401*000000103*0*P*>~\
GS*IN*VENDOR01*BOMCAD01*20260415*1200*103*X*004010~\
ST*810*0001~\
BIG*20260415*INV-ZERO-810*20260401*PO-ZERO-1***DI~\
CUR*SE*USD~\
N1*SE*Empty Vendor*92*V-ZERO~\
N1*BY*VoltTrack US*92*US01~\
TDS*0~\
CTT*0~\
SE*8*0001~\
GE*1*103~\
IEA*1*000000103~";
    let (_, invs_zero) = Edi810::parse(zero_line_810).expect("syntactic parse succeeds");
    assert!(
        invs_zero[0].to_tax_invoice(co).is_err(),
        "zero-line 810 invoice with no IT1 segments must fail"
    );
}

#[test]
fn regression_rt4_p5_p1_02_idoc_invoic02_rejects_negative_withholding_mismatches_and_zero_lines() {
    let co = CompanyCode::new("US01");

    // 1. Valid baseline with matching line E1EDP26(005)=100.00 and summary E1EDS01(012)=100.00.
    let valid_wh_flat = "\
EDI_DC40|DOCNUM=0000000000050001|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-WH|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-WH-OK|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=100.00|NETWR=1000.00
E1EDP19|QUALF=001|IDTNR=PART-WH-1|KTEXT=Machined Bracket
E1EDP04|MWSKZ=S|MSATZ=10|MWSBT=100.00
E1EDP26|QUALF=005|BETRG=100.00
E1EDS01|SUMID=010|SUMME=1000.00|SUNIT=USD
E1EDS01|SUMID=005|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=012|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=1000.00|SUNIT=USD
";
    let SapIdoc::Invoic02(ok_idoc) = SapIdoc::parse_auto(valid_wh_flat).unwrap() else {
        panic!("expected Invoic02");
    };
    let ok_inv = ok_idoc
        .to_tax_invoice(co.clone())
        .expect("matching line and summary withholding must succeed");
    assert_eq!(ok_inv.subtotal, dec("1000.00"));
    assert_eq!(ok_inv.tax_total, dec("100.00"));
    assert_eq!(ok_inv.withholding_total, dec("100.00"));
    assert_eq!(ok_inv.grand_total, dec("1000.00"));

    // 2. Negative E1EDS01(012) summary withholding (-250.00) inflating grand_total MUST be rejected.
    let neg_summary_wh = "\
EDI_DC40|DOCNUM=0000000000050002|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-WH|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-NEG-SUM-WH|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=100.00|NETWR=1000.00
E1EDP19|QUALF=001|IDTNR=PART-WH-1|KTEXT=Machined Bracket
E1EDP04|MWSKZ=S|MSATZ=10|MWSBT=100.00
E1EDS01|SUMID=010|SUMME=1000.00|SUNIT=USD
E1EDS01|SUMID=005|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=012|SUMME=-250.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=1350.00|SUNIT=USD
";
    let SapIdoc::Invoic02(neg_sum_idoc) = SapIdoc::parse_auto(neg_summary_wh).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(
        matches!(neg_sum_idoc.to_tax_invoice(co.clone()), Err(WireError::IdocParse(_))),
        "negative E1EDS01(012) summary withholding on standard INVOIC02 must be rejected"
    );

    // 3. Negative E1EDP26(005) line withholding (-50.00) MUST be rejected.
    let neg_line_wh = "\
EDI_DC40|DOCNUM=0000000000050003|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-WH|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-NEG-LINE-WH|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=100.00|NETWR=1000.00
E1EDP19|QUALF=001|IDTNR=PART-WH-1|KTEXT=Machined Bracket
E1EDP04|MWSKZ=S|MSATZ=10|MWSBT=100.00
E1EDP26|QUALF=005|BETRG=-50.00
E1EDS01|SUMID=010|SUMME=1000.00|SUNIT=USD
E1EDS01|SUMID=005|SUMME=100.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=1150.00|SUNIT=USD
";
    let SapIdoc::Invoic02(neg_line_idoc) = SapIdoc::parse_auto(neg_line_wh).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(
        matches!(neg_line_idoc.to_tax_invoice(co.clone()), Err(WireError::IdocParse(_))),
        "negative E1EDP26(005) line withholding on standard INVOIC02 must be rejected"
    );

    // 4a. Mismatched summary vs line withholding: summary=0.00 vs line=100.00 MUST be rejected.
    let mismatch_zero_sum = valid_wh_flat
        .replace("SUMID=012|SUMME=100.00", "SUMID=012|SUMME=0.00")
        .replace("SUMID=011|SUMME=1000.00", "SUMID=011|SUMME=1100.00");
    let SapIdoc::Invoic02(mismatch_zero_idoc) = SapIdoc::parse_auto(&mismatch_zero_sum).unwrap()
    else {
        panic!("expected Invoic02");
    };
    assert!(
        matches!(mismatch_zero_idoc.to_tax_invoice(co.clone()), Err(WireError::IdocParse(_))),
        "E1EDS01(012)=0.00 vs E1EDP26(005)=100.00 must be rejected"
    );

    // 4b. Mismatched summary vs line withholding: summary=500.00 vs line=100.00 MUST be rejected.
    let mismatch_high_sum = valid_wh_flat
        .replace("SUMID=012|SUMME=100.00", "SUMID=012|SUMME=500.00")
        .replace("SUMID=011|SUMME=1000.00", "SUMID=011|SUMME=600.00");
    let SapIdoc::Invoic02(mismatch_high_idoc) = SapIdoc::parse_auto(&mismatch_high_sum).unwrap()
    else {
        panic!("expected Invoic02");
    };
    assert!(
        matches!(mismatch_high_idoc.to_tax_invoice(co.clone()), Err(WireError::IdocParse(_))),
        "E1EDS01(012)=500.00 vs E1EDP26(005)=100.00 must be rejected"
    );

    // 5. Zero-line INVOIC02 with no E1EDP01 segments MUST be rejected.
    let zero_line_idoc_flat = "\
EDI_DC40|DOCNUM=0000000000050004|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=VENDOR-ZERO|RCVPRN=US01|CREDAT=20260415|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-ZERO-LINES|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260415
E1EDS01|SUMID=001|SUMME=0
E1EDS01|SUMID=010|SUMME=0.00|SUNIT=USD
E1EDS01|SUMID=011|SUMME=0.00|SUNIT=USD
";
    let SapIdoc::Invoic02(zero_idoc) = SapIdoc::parse_auto(zero_line_idoc_flat).unwrap() else {
        panic!("expected Invoic02");
    };
    assert!(
        matches!(zero_idoc.to_tax_invoice(co), Err(WireError::IdocParse(_))),
        "zero-line INVOIC02 with no E1EDP01 items must be rejected"
    );
}

#[tokio::test]
async fn regression_rt4_p5_p1_03_odata_post_sales_order_u64_max_explicit_id_does_not_poison_sequence() {
    let ds = Arc::new(ODataDataset::new());
    let app = odata_router(ds);

    // 1) POST explicit SalesOrder = "SO-18446744073709551615" (u64::MAX) -> 201 Created.
    let max_id = format!("SO-{}", u64::MAX);
    let body_max = json!({
        "SalesOrder": max_id,
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-MAX",
        "TransactionCurrency": "USD",
        "to_Item": [{
            "Material": "MAT-MAX",
            "RequestedQuantity": "1",
            "UnitPrice": "10.00"
        }]
    });
    let req_max = Request::builder()
        .method(Method::POST)
        .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
        .header("content-type", "application/json")
        .body(Body::from(body_max.to_string()))
        .unwrap();
    let resp_max = app.clone().oneshot(req_max).await.unwrap();
    assert_eq!(resp_max.status(), StatusCode::CREATED);
    let bytes_max = to_bytes(resp_max.into_body(), usize::MAX).await.unwrap();
    let v_max: Value = serde_json::from_slice(&bytes_max).unwrap();
    assert_eq!(v_max["SalesOrder"].as_str(), Some(max_id.as_str()));

    // 2) Subsequent auto-ID POST calls MUST continue allocating sequential IDs cleanly (no overflow).
    let mut auto_ids = Vec::new();
    for idx in 1..=2 {
        let body_auto = json!({
            "SalesOrganization": "US01",
            "SoldToParty": format!("CUST-AUTO-{idx}"),
            "TransactionCurrency": "USD",
            "to_Item": [{
                "Material": format!("MAT-AUTO-{idx}"),
                "RequestedQuantity": "2",
                "UnitPrice": "25.00"
            }]
        });
        let req_auto = Request::builder()
            .method(Method::POST)
            .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
            .header("content-type", "application/json")
            .body(Body::from(body_auto.to_string()))
            .unwrap();
        let resp_auto = app.clone().oneshot(req_auto).await.unwrap();
        assert_eq!(
            resp_auto.status(),
            StatusCode::CREATED,
            "auto-ID SalesOrder POST #{idx} must succeed after u64::MAX explicit ID"
        );
        let bytes_auto = to_bytes(resp_auto.into_body(), usize::MAX).await.unwrap();
        let v_auto: Value = serde_json::from_slice(&bytes_auto).unwrap();
        auto_ids.push(
            v_auto["SalesOrder"]
                .as_str()
                .expect("SalesOrder string")
                .to_string(),
        );
    }
    assert_eq!(auto_ids, vec!["SO-100001".to_string(), "SO-100002".to_string()]);

    let (st_list, _, list_body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    let list_val: Value = serde_json::from_str(&list_body).unwrap();
    let rows = list_val["value"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
}

#[test]
fn regression_rt4_p6_p1_02_idoc_xml_rejects_multiple_idocs_dup_edi_dc40_and_dup_e1edk01() {
    use bomcad_wire::{Invoic02Idoc, Orders05Idoc, SapIdoc};

    // 1) Multi-IDoc INVOIC02 XML with two sibling <IDOC> blocks -> MUST be rejected!
    let multi_invoic_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000001</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>INV-1</BELNR><BSART>INVO</BSART></E1EDK01>
    <E1EDKA1 SEGMENT="1"><PARVW>RS</PARVW><PARTN>V1</PARTN><NAME1>Vendor1</NAME1></E1EDKA1>
    <E1EDP01 SEGMENT="1"><POSEX>10</POSEX><MENGE>1</MENGE><MENEE>EA</MENEE><VPREI>100</VPREI><PEINH>1</PEINH>
      <E1EDP19 SEGMENT="1"><QUALF>001</QUALF><IDTNR>P1</IDTNR><KTEXT>Part</KTEXT></E1EDP19>
    </E1EDP01>
  </IDOC>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000002</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V2</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>USD</CURCY><BELNR>INV-2</BELNR><BSART>INVO</BSART></E1EDK01>
  </IDOC>
</INVOIC02>"#;
    assert!(SapIdoc::parse_xml(multi_invoic_xml).is_err());
    assert!(Invoic02Idoc::parse_xml(multi_invoic_xml).is_err());

    // 2) Multi-IDoc ORDERS05 XML -> MUST be rejected!
    let multi_orders_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ORDERS05>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000001</DOCNUM><IDOCTYP>ORDERS05</IDOCTYP><MESTYP>ORDERS</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>PO-1</BELNR><BSART>NB</BSART></E1EDK01>
  </IDOC>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000002</DOCNUM><IDOCTYP>ORDERS05</IDOCTYP><MESTYP>ORDERS</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V2</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>USD</CURCY><BELNR>PO-2</BELNR><BSART>NB</BSART></E1EDK01>
  </IDOC>
</ORDERS05>"#;
    assert!(Orders05Idoc::parse_xml(multi_orders_xml).is_err());

    // 3) Single <IDOC> with duplicate <EDI_DC40> -> MUST be rejected!
    let dup_ctrl_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000001</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000002</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V2</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>INV-1</BELNR><BSART>INVO</BSART></E1EDK01>
  </IDOC>
</INVOIC02>"#;
    assert!(Invoic02Idoc::parse_xml(dup_ctrl_xml).is_err());

    // 4) Single <IDOC> with duplicate <E1EDK01> header -> MUST be rejected for both INVOIC02 and ORDERS05!
    let dup_hdr_invoic = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000001</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>INV-1</BELNR><BSART>INVO</BSART></E1EDK01>
    <E1EDK01 SEGMENT="1"><CURCY>USD</CURCY><BELNR>INV-SPOOF</BELNR><BSART>INVO</BSART></E1EDK01>
  </IDOC>
</INVOIC02>"#;
    assert!(Invoic02Idoc::parse_xml(dup_hdr_invoic).is_err());

    let dup_hdr_orders = r#"<?xml version="1.0" encoding="UTF-8"?>
<ORDERS05>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000001</DOCNUM><IDOCTYP>ORDERS05</IDOCTYP><MESTYP>ORDERS</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>PO-1</BELNR><BSART>NB</BSART></E1EDK01>
    <E1EDK01 SEGMENT="1"><CURCY>USD</CURCY><BELNR>PO-SPOOF</BELNR><BSART>NB</BSART></E1EDK01>
  </IDOC>
</ORDERS05>"#;
    assert!(Orders05Idoc::parse_xml(dup_hdr_orders).is_err());
}

// ============================================================================
// Wave 8 Pass 7 Permanent Regression Tests (RT4-P7-002, RT4-P7-003)
// ============================================================================

#[test]
fn regression_rt4_p7_002_invoic02_e1edp26_e1edp04_conflict_and_duplicate_e1eds01_rejected() {
    let co = CompanyCode::new("US01");

    // 1. XML INVOIC02: E1EDP04(190.00) + conflicting E1EDP26(004)=0.00 + negative E1EDP26(004)=-500.00 MUST fail!
    let bad_xml_full = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000099</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
      <CREDAT>20260601</CREDAT><CRETIM>120000</CRETIM>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>INV-CONFLICT</BELNR><BSART>INVO</BSART></E1EDK01>
    <E1EDKA1 SEGMENT="1"><PARVW>RS</PARVW><PARTN>V1</PARTN><NAME1>Vendor1</NAME1></E1EDKA1>
    <E1EDP01 SEGMENT="1">
      <POSEX>10</POSEX><MENGE>10</MENGE><MENEE>EA</MENEE><VPREI>100.00</VPREI><PEINH>1</PEINH><NETWR>1000.00</NETWR>
      <E1EDP19 SEGMENT="1"><QUALF>001</QUALF><IDTNR>P1</IDTNR><KTEXT>Part 1</KTEXT></E1EDP19>
      <E1EDP04 SEGMENT="1"><MWSKZ>V1</MWSKZ><MSATZ>19.00</MSATZ><MWSBT>190.00</MWSBT></E1EDP04>
      <E1EDP26 SEGMENT="1"><QUALF>004</QUALF><BETRG>0.00</BETRG></E1EDP26>
      <E1EDP26 SEGMENT="1"><QUALF>004</QUALF><BETRG>-500.00</BETRG></E1EDP26>
    </E1EDP01>
    <E1EDS01 SEGMENT="1"><SUMID>010</SUMID><SUMME>1000.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
    <E1EDS01 SEGMENT="1"><SUMID>010</SUMID><SUMME>999999.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
    <E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>1000.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
    <E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>1.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
  </IDOC>
</INVOIC02>"#;
    let parsed = Invoic02Idoc::parse_xml(bad_xml_full).unwrap();
    assert!(
        parsed.to_tax_invoice(co.clone()).is_err(),
        "conflicting E1EDP04/E1EDP26(004) + negative E1EDP26(004) + dup E1EDS01 MUST fail"
    );

    // 2. Single conflicting E1EDP26(004)=0.00 vs E1EDP04(190.00) (XML) -> MUST fail!
    let conflict_only_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <TABNAM>EDI_DC40</TABNAM><DOCNUM>0000000000000100</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP>
      <SNDPOR>SAP1</SNDPOR><SNDPRT>LS</SNDPRT><SNDPRN>V1</SNDPRN>
      <RCVPOR>BOM1</RCVPOR><RCVPRT>LS</RCVPRT><RCVPRN>US01</RCVPRN>
      <CREDAT>20260601</CREDAT><CRETIM>120000</CRETIM>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>INV-C2</BELNR><BSART>INVO</BSART></E1EDK01>
    <E1EDKA1 SEGMENT="1"><PARVW>RS</PARVW><PARTN>V1</PARTN><NAME1>Vendor1</NAME1></E1EDKA1>
    <E1EDP01 SEGMENT="1">
      <POSEX>10</POSEX><MENGE>10</MENGE><MENEE>EA</MENEE><VPREI>100.00</VPREI><PEINH>1</PEINH><NETWR>1000.00</NETWR>
      <E1EDP19 SEGMENT="1"><QUALF>001</QUALF><IDTNR>P1</IDTNR><KTEXT>Part 1</KTEXT></E1EDP19>
      <E1EDP04 SEGMENT="1"><MWSKZ>V1</MWSKZ><MSATZ>19.00</MSATZ><MWSBT>190.00</MWSBT></E1EDP04>
      <E1EDP26 SEGMENT="1"><QUALF>004</QUALF><BETRG>0.00</BETRG></E1EDP26>
    </E1EDP01>
    <E1EDS01 SEGMENT="1"><SUMID>010</SUMID><SUMME>1000.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
    <E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>1000.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
  </IDOC>
</INVOIC02>"#;
    let parsed_c2 = Invoic02Idoc::parse_xml(conflict_only_xml).unwrap();
    let err_c2 = parsed_c2.to_tax_invoice(co.clone()).unwrap_err();
    assert!(
        err_c2.to_string().contains("conflicts with E1EDP04"),
        "expected E1EDP26/E1EDP04 conflict error, got {err_c2}"
    );

    // 3. Flat-file INVOIC02: duplicate E1EDS01(010), duplicate E1EDS01(011), and extra negative E1EDP26(004) MUST fail!
    let flat_base = "\
EDI_DC40|TABNAM=EDI_DC40|DOCNUM=0000000000000101|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPOR=SAP1|SNDPRT=LS|SNDPRN=V1|RCVPOR=BOM1|RCVPRT=LS|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=EUR|BELNR=INV-FLAT-1|BSART=INVO
E1EDKA1|PARVW=RS|PARTN=V1|NAME1=Vendor1
E1EDP01|POSEX=10|MENGE=10|MENEE=EA|VPREI=100.00|PEINH=1|NETWR=1000.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Part 1
E1EDP04|MWSKZ=V1|MSATZ=19.00|MWSBT=190.00
E1EDP26|QUALF=004|BETRG=100.00
E1EDP26|QUALF=004|BETRG=90.00
E1EDS01|SUMID=001|SUMME=1
E1EDS01|SUMID=010|SUMME=1000.00|SUNIT=EUR
E1EDS01|SUMID=005|SUMME=190.00|SUNIT=EUR
E1EDS01|SUMID=011|SUMME=1190.00|SUNIT=EUR";
    // Baseline flat file with two positive E1EDP26(004) summing to 190.00 matching E1EDP04(190.00) MUST succeed!
    let ok_flat = Invoic02Idoc::parse_flat(flat_base)
        .unwrap()
        .to_tax_invoice(co.clone())
        .unwrap();
    assert_eq!(ok_flat.tax_total, Decimal::new(19000, 2));
    assert_eq!(ok_flat.grand_total, Decimal::new(119000, 2));

    // Flat file with duplicate conflicting E1EDS01(010) MUST fail!
    let dup_s10 = format!("{flat_base}\nE1EDS01|SUMID=010|SUMME=999999.00|SUNIT=EUR");
    assert!(
        Invoic02Idoc::parse_flat(&dup_s10)
            .unwrap()
            .to_tax_invoice(co.clone())
            .is_err(),
        "duplicate E1EDS01(010) in flat-file INVOIC02 must fail"
    );

    // Flat file with duplicate conflicting E1EDS01(011) MUST fail!
    let dup_s11 = format!("{flat_base}\nE1EDS01|SUMID=011|SUMME=1.00|SUNIT=EUR");
    assert!(
        Invoic02Idoc::parse_flat(&dup_s11)
            .unwrap()
            .to_tax_invoice(co.clone())
            .is_err(),
        "duplicate E1EDS01(011) in flat-file INVOIC02 must fail"
    );

    // Flat file with second negative E1EDP26(004)=-50.00 MUST fail!
    let neg_p26 = flat_base.replace(
        "E1EDP26|QUALF=004|BETRG=90.00",
        "E1EDP26|QUALF=004|BETRG=-50.00",
    );
    assert!(
        Invoic02Idoc::parse_flat(&neg_p26)
            .unwrap()
            .to_tax_invoice(co)
            .is_err(),
        "negative second E1EDP26(004) on standard INVOIC02 must fail"
    );
}

#[test]
fn regression_rt4_p7_003_x12_810_multi_jurisdiction_summary_txi_and_nonpositive_cur_fx() {
    let co = CompanyCode::new("US01");

    let build_810 = |cur_seg: &str, txi_segs: &str| {
        let mut body_segs: Vec<String> = vec![
            "ST*810*0001".into(),
            "BIG*20260601*INV-810-P7**PO-1***DI".into(),
        ];
        if !cur_seg.is_empty() {
            body_segs.push(cur_seg.into());
        }
        body_segs.extend([
            "N1*SE*Canadian Supplier*92*SUP1".into(),
            "N1*BY*US Buyer*92*BUY1".into(),
            "IT1*1*1*EA*500.00**VP*P1".into(),
            "IT1*2*1*EA*500.00**VP*P2".into(),
            "TDS*112000".into(),
        ]);
        for s in txi_segs.split('~').filter(|s| !s.is_empty()) {
            body_segs.push(s.to_string());
        }
        body_segs.push("CTT*2".into());
        let se_count = body_segs.len() + 1;
        body_segs.push(format!("SE*{se_count}*0001"));
        format!(
            "ISA*00*          *00*          *ZZ*SENDER         *ZZ*RECEIVER       *260601*1200*U*00401*000000001*0*P*:~\
             GS*IN*SENDER*RECEIVER*20260601*1200*1*X*004010~{}~\
             GE*1*1~IEA*1*000000001~",
            body_segs.join("~")
        )
    };

    // 1. Negative and zero CUR FX rates MUST be rejected at parse time!
    for bad_cur in ["CUR*SE*CAD*-1.35", "CUR*SE*CAD*0", "CUR*SE*CAD*0.00"] {
        let raw = build_810(bad_cur, "TXI*GS*50.00*5~TXI*SP*70.00*7");
        assert!(
            Edi810::parse(&raw).is_err(),
            "810 with non-positive {bad_cur} MUST fail parse"
        );
    }

    // 2. Positive CUR FX + multi-jurisdiction summary TXI (5% GST + 7% PST = 12%) MUST allocate 12% ($60/$60)!
    let good_raw = build_810("CUR*SE*CAD*1.35", "TXI*GS*50.00*5~TXI*SP*70.00*7");
    let mut parsed = Edi810::parse(&good_raw).unwrap().1.remove(0);
    let inv = parsed
        .to_tax_invoice(co.clone())
        .unwrap();
    assert_eq!(inv.fx_rate_to_functional, Decimal::new(135, 2));
    assert_eq!(inv.subtotal, Decimal::new(100000, 2));
    assert_eq!(inv.tax_total, Decimal::new(12000, 2));
    assert_eq!(inv.grand_total, Decimal::new(112000, 2));
    assert_eq!(inv.lines.len(), 2);
    assert_eq!(inv.lines[0].tax_rate, Decimal::new(12, 2));
    assert_eq!(inv.lines[0].tax_amount, Decimal::new(6000, 2));
    assert_eq!(inv.lines[1].tax_rate, Decimal::new(12, 2));
    assert_eq!(inv.lines[1].tax_amount, Decimal::new(6000, 2));

    // 3. Direct struct construction with non-positive fx_rate MUST also fail in to_tax_invoice!
    parsed.fx_rate = Some(Decimal::new(-135, 2));
    assert!(
        parsed
            .to_tax_invoice(co.clone())
            .is_err(),
        "to_tax_invoice must reject negative fx_rate"
    );
    parsed.fx_rate = Some(Decimal::ZERO);
    assert!(
        parsed
            .to_tax_invoice(co.clone())
            .is_err(),
        "to_tax_invoice must reject zero fx_rate"
    );

    // 4. Multi-jurisdiction summary TXI where one TXI omits percent falls back to summary_tax_total / subtotal = 0.12!
    let mixed_raw = build_810("CUR*SE*CAD*1.35", "TXI*GS*50.00*5~TXI*SP*70.00");
    let mixed = Edi810::parse(&mixed_raw)
        .unwrap()
        .1
        .remove(0)
        .to_tax_invoice(co)
        .unwrap();
    assert_eq!(mixed.lines[0].tax_rate, Decimal::new(12, 2));
    assert_eq!(mixed.lines[0].tax_amount, Decimal::new(6000, 2));
    assert_eq!(mixed.lines[1].tax_rate, Decimal::new(12, 2));
    assert_eq!(mixed.lines[1].tax_amount, Decimal::new(6000, 2));
}

#[test]
fn regression_rt4_p8_002_summary_only_tax_allocation_never_negative_on_multi_rate_or_exempt() {
    let co = CompanyCode::new("DE01");

    // 1a. X12 810 EU multi-rate summary VAT (100 EUR @ 19% = 19.00 + 50 EUR @ 7% = 3.50 -> tax = 22.50)
    let x12_eu_multirate = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000010*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*10*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-EU-MR*20260525*PO-EU-1***DI~\
        CUR*SE*EUR*1.00~\
        N1*SE*Munich Sensors GmbH*92*DE123456789~\
        N1*BT*Berlin Robotics AG*92*DE987654321~\
        IT1*1*1*EA*100.00**VP*PART-STD-19~\
        IT1*2*1*EA*50.00**VP*PART-RED-07~\
        TDS*17250~\
        TXI*VA*19.00*19~\
        TXI*VA*3.50*7~\
        SE*11*0001~\
        GE*1*10~\
        IEA*1*000000010~";
    let (_, docs) = Edi810::parse(x12_eu_multirate).expect("parse X12 810 EU multi-rate VAT");
    let inv_eu = docs[0]
        .to_tax_invoice(co.clone())
        .expect("convert X12 810 EU multi-rate VAT");
    assert_eq!(inv_eu.subtotal, Decimal::new(15000, 2));
    assert_eq!(inv_eu.tax_total, Decimal::new(2250, 2));
    assert_eq!(inv_eu.grand_total, Decimal::new(17250, 2));
    assert_eq!(inv_eu.lines.len(), 2);
    assert!(
        inv_eu.lines.iter().all(|l| l.tax_amount >= Decimal::ZERO),
        "X12 810 EU multi-rate summary VAT must never produce negative line tax: {:?}",
        inv_eu.lines
    );
    assert_eq!(inv_eu.lines[0].tax_amount, Decimal::new(1500, 2));
    assert_eq!(inv_eu.lines[1].tax_amount, Decimal::new(750, 2));
    assert_eq!(inv_eu.lines[0].tax_rate, Decimal::new(15, 2));
    assert_eq!(inv_eu.lines[1].tax_rate, Decimal::new(15, 2));
    assert_eq!(
        inv_eu.lines.iter().map(|l| l.tax_amount).sum::<Decimal>(),
        inv_eu.tax_total
    );

    // 1b. X12 810 US mixed exempt + taxable (150 USD exempt + 50 USD @ 8% = 4.00)
    let x12_us_mixed = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000011*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*11*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-US-EX*20260525*PO-US-1***DI~\
        CUR*SE*USD*1.00~\
        N1*SE*Omaha Parts Inc*92*47-1234567~\
        N1*BT*Midwest Mfg LLC*92*47-7654321~\
        IT1*1*1*EA*150.00**VP*EXEMPT-MAT~\
        IT1*2*1*EA*50.00**VP*TAXABLE-TOOL~\
        TDS*20400~\
        TXI*ST*4.00*8~\
        SE*10*0001~\
        GE*1*11~\
        IEA*1*000000011~";
    let (_, docs_us) = Edi810::parse(x12_us_mixed).expect("parse X12 810 US mixed exempt");
    let inv_us = docs_us[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("convert X12 810 US mixed exempt");
    assert_eq!(inv_us.subtotal, Decimal::new(20000, 2));
    assert_eq!(inv_us.tax_total, Decimal::new(400, 2));
    assert!(
        inv_us.lines.iter().all(|l| l.tax_amount >= Decimal::ZERO),
        "X12 810 US mixed exempt/taxable must never produce negative line tax: {:?}",
        inv_us.lines
    );
    assert_eq!(inv_us.lines[0].tax_amount, Decimal::new(300, 2));
    assert_eq!(inv_us.lines[1].tax_amount, Decimal::new(100, 2));
    assert_eq!(inv_us.lines[0].tax_rate, Decimal::new(2, 2));

    // 1c. X12 810 with 4 positive lines including a tiny last line (10, 10, 10, 0.01; tax=0.05)
    //     must stay strictly non-negative across all lines via cumulative proportional rounding.
    let x12_tiny_tail = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000012*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*12*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-TINY-TAIL*20260525*PO-TT-1***DI~\
        CUR*SE*USD*1.00~\
        N1*SE*Omaha Parts Inc*92*47-1234567~\
        N1*BT*Midwest Mfg LLC*92*47-7654321~\
        IT1*1*1*EA*10.00**VP*P1~\
        IT1*2*1*EA*10.00**VP*P2~\
        IT1*3*1*EA*10.00**VP*P3~\
        IT1*4*1*EA*0.01**VP*P4~\
        TDS*3006~\
        TXI*ST*0.05*8~\
        SE*12*0001~\
        GE*1*12~\
        IEA*1*000000012~";
    let (_, docs_tt) = Edi810::parse(x12_tiny_tail).expect("parse tiny-tail 810");
    let inv_tt = docs_tt[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("convert tiny-tail 810");
    assert!(
        inv_tt.lines.iter().all(|l| l.tax_amount >= Decimal::ZERO),
        "tiny-tail 810 must never produce negative line tax: {:?}",
        inv_tt.lines
    );
    assert_eq!(
        inv_tt.lines.iter().map(|l| l.tax_amount).sum::<Decimal>(),
        Decimal::new(5, 2)
    );

    // 2a. SAP INVOIC02 EU multi-rate header-only VAT (19% = 19.00 + 7% = 3.50 on 100 + 50 EUR)
    let idoc_eu_multirate = "\
EDI_DC40|DOCNUM=0000000000900001|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=DE-VENDOR|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=EUR|BELNR=INV-IDOC-MR|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDK04|MWSKZ=V1|MSATZ=19|MWSBT=19.00
E1EDK04|MWSKZ=V2|MSATZ=7|MWSBT=3.50
E1EDKA1|PARVW=RS|PARTN=V-DE|NAME1=Munich Sensors GmbH|LAND1=DE|STRAS=Ring 1|ORT01=Munich|PSTLZ=80331
E1EDKA1|PARVW=RE|PARTN=B-DE|NAME1=Berlin Robotics AG|LAND1=DE|STRAS=Allee 2|ORT01=Berlin|PSTLZ=10115
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=002|IDTNR=PART-STD-19|KTEXT=Standard VAT 19% item
E1EDP01|POSEX=000020|MENGE=1|MENEE=EA|VPREI=50.00|NETWR=50.00
E1EDP19|QUALF=002|IDTNR=PART-RED-07|KTEXT=Reduced VAT 7% item
E1EDS01|SUMID=010|SUMME=150.00
E1EDS01|SUMID=005|SUMME=22.50
E1EDS01|SUMID=011|SUMME=172.50";
    let SapIdoc::Invoic02(idoc_eu) = SapIdoc::parse_auto(idoc_eu_multirate).unwrap() else {
        panic!("expected INVOIC02");
    };
    let tax_idoc_eu = idoc_eu
        .to_tax_invoice(co)
        .expect("convert INVOIC02 EU multi-rate VAT");
    assert_eq!(tax_idoc_eu.subtotal, Decimal::new(15000, 2));
    assert_eq!(tax_idoc_eu.tax_total, Decimal::new(2250, 2));
    assert!(
        tax_idoc_eu.lines.iter().all(|l| l.tax_amount >= Decimal::ZERO),
        "INVOIC02 EU multi-rate header VAT must never produce negative line tax: {:?}",
        tax_idoc_eu.lines
    );
    assert_eq!(tax_idoc_eu.lines[0].tax_amount, Decimal::new(1500, 2));
    assert_eq!(tax_idoc_eu.lines[1].tax_amount, Decimal::new(750, 2));
    assert_eq!(tax_idoc_eu.lines[0].tax_rate, Decimal::new(15, 2));
    assert_eq!(tax_idoc_eu.lines[1].tax_rate, Decimal::new(15, 2));

    // 2b. SAP INVOIC02 US mixed exempt + taxable (150 USD exempt + 50 USD @ 8% = 4.00)
    let idoc_us_mixed = "\
EDI_DC40|DOCNUM=0000000000900002|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=US-VENDOR|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-IDOC-EX|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDK04|MWSKZ=ST|MSATZ=8|MWSBT=4.00
E1EDKA1|PARVW=RS|PARTN=V-US|NAME1=Omaha Parts Inc|LAND1=US|STRAS=100 Main|ORT01=Omaha|PSTLZ=68102
E1EDKA1|PARVW=RE|PARTN=B-US|NAME1=Midwest Mfg LLC|LAND1=US|STRAS=200 Dodge|ORT01=Omaha|PSTLZ=68114
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=150.00|NETWR=150.00
E1EDP19|QUALF=002|IDTNR=EXEMPT-MAT|KTEXT=Exempt item
E1EDP01|POSEX=000020|MENGE=1|MENEE=EA|VPREI=50.00|NETWR=50.00
E1EDP19|QUALF=002|IDTNR=TAXABLE-TOOL|KTEXT=Taxable item
E1EDS01|SUMID=010|SUMME=200.00
E1EDS01|SUMID=005|SUMME=4.00
E1EDS01|SUMID=011|SUMME=204.00";
    let SapIdoc::Invoic02(idoc_us) = SapIdoc::parse_auto(idoc_us_mixed).unwrap() else {
        panic!("expected INVOIC02");
    };
    let tax_idoc_us = idoc_us
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("convert INVOIC02 US mixed exempt");
    assert_eq!(tax_idoc_us.subtotal, Decimal::new(20000, 2));
    assert_eq!(tax_idoc_us.tax_total, Decimal::new(400, 2));
    assert!(
        tax_idoc_us.lines.iter().all(|l| l.tax_amount >= Decimal::ZERO),
        "INVOIC02 US mixed exempt/taxable must never produce negative line tax: {:?}",
        tax_idoc_us.lines
    );
    assert_eq!(tax_idoc_us.lines[0].tax_amount, Decimal::new(300, 2));
    assert_eq!(tax_idoc_us.lines[1].tax_amount, Decimal::new(100, 2));
    assert_eq!(tax_idoc_us.lines[0].tax_rate, Decimal::new(2, 2));
}

#[test]
fn regression_rt4_p9_p0_01_orders05_to_sales_order_netwr_math_sign_and_overflow_checks() {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("edi-so");
    let defaults = SoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: CustomerId::new("CUST-1"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
    };

    // 1. Subtotal Decimal::MAX overflow must return Err (never panic).
    let overflow_idoc = "\
EDI_DC40|DOCNUM=0000000000910001|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=CUST1|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=SO-OVF-1|WKURS=1.00|BSART=OR
E1EDKA1|PARVW=AG|PARTN=CUST-1|NAME1=Acme Corp
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=79228162514264337593543950335|NETWR=79228162514264337593543950335
E1EDP19|QUALF=002|IDTNR=PART-A
E1EDP01|POSEX=000020|MENGE=1|MENEE=EA|VPREI=1|NETWR=1
E1EDP19|QUALF=002|IDTNR=PART-B";
    let SapIdoc::Orders05(o_ovf) = SapIdoc::parse_auto(overflow_idoc).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert!(
        o_ovf
            .to_sales_order(&defaults, &actor, &store, "wire-test")
            .is_err(),
        "subtotal overflow in ORDERS05 must return Err without panicking"
    );

    // 2. Negative NETWR rejected.
    let neg_netwr = "\
EDI_DC40|DOCNUM=0000000000910002|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=CUST1|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=SO-NEG-1|WKURS=1.00|BSART=OR
E1EDKA1|PARVW=AG|PARTN=CUST-1|NAME1=Acme Corp
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=100.00|NETWR=-50000.00
E1EDP19|QUALF=002|IDTNR=PART-A";
    let SapIdoc::Orders05(o_neg) = SapIdoc::parse_auto(neg_netwr).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert!(
        o_neg
            .to_sales_order(&defaults, &actor, &store, "wire-test")
            .is_err(),
        "negative NETWR must be rejected"
    );

    // 3. Forged NETWR inconsistent with MENGE * VPREI rejected.
    let forged_netwr = "\
EDI_DC40|DOCNUM=0000000000910003|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=CUST1|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=SO-FORGED-1|WKURS=1.00|BSART=OR
E1EDKA1|PARVW=AG|PARTN=CUST-1|NAME1=Acme Corp
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=0|NETWR=50000.00
E1EDP19|QUALF=002|IDTNR=PART-A";
    let SapIdoc::Orders05(o_forged) = SapIdoc::parse_auto(forged_netwr).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert!(
        o_forged
            .to_sales_order(&defaults, &actor, &store, "wire-test")
            .is_err(),
        "forged NETWR inconsistent with qty * unit_price must be rejected"
    );

    // 4. Non-positive MENGE or negative VPREI rejected.
    let bad_qty = "\
EDI_DC40|DOCNUM=0000000000910004|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=CUST1|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=SO-BADQ-1|WKURS=1.00|BSART=OR
E1EDKA1|PARVW=AG|PARTN=CUST-1|NAME1=Acme Corp
E1EDP01|POSEX=000010|MENGE=0|MENEE=EA|VPREI=100.00|NETWR=0
E1EDP19|QUALF=002|IDTNR=PART-A";
    let SapIdoc::Orders05(o_badq) = SapIdoc::parse_auto(bad_qty).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert!(
        o_badq
            .to_sales_order(&defaults, &actor, &store, "wire-test")
            .is_err(),
        "zero MENGE must be rejected"
    );
}

#[test]
fn regression_rt4_p9_p1_01_omitted_wkurs_uses_defaults_and_nonpositive_wkurs_peinh_cur03_rejected() {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("edi-fx");

    // 1. Omitted WKURS in ORDERS05 falls back to defaults.fx_rate_to_functional (1.10) for both PO and SO.
    let omitted_wkurs_po = "\
EDI_DC40|DOCNUM=0000000000910101|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=BOMCAD|RCVPRN=VEND1|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=EUR|BELNR=PO-FX-DEF|BSART=NB
E1EDKA1|PARVW=LF|PARTN=VEND-EU|NAME1=Euro Supplier
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=50.00|NETWR=500.00
E1EDP19|QUALF=002|IDTNR=PART-EU";
    let SapIdoc::Orders05(idoc_po) = SapIdoc::parse_auto(omitted_wkurs_po).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert_eq!(idoc_po.header.wkurs, None);
    let po_defaults = PoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("VEND-EU"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: dec("1.10"),
    };
    let po = idoc_po
        .to_purchase_order(&po_defaults, &actor, &store, "wire-test")
        .unwrap();
    assert_eq!(po.fx_rate_to_functional, dec("1.10"));

    let omitted_wkurs_so = "\
EDI_DC40|DOCNUM=0000000000910102|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=CUST1|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=EUR|BELNR=SO-FX-DEF|BSART=OR
E1EDKA1|PARVW=AG|PARTN=CUST-EU|NAME1=Euro Customer
E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=50.00|NETWR=500.00
E1EDP19|QUALF=002|IDTNR=PART-EU";
    let SapIdoc::Orders05(idoc_so) = SapIdoc::parse_auto(omitted_wkurs_so).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert_eq!(idoc_so.header.wkurs, None);
    let so_defaults = SoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: CustomerId::new("CUST-EU"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: dec("1.10"),
    };
    let so = idoc_so
        .to_sales_order(&so_defaults, &actor, &store, "wire-test")
        .unwrap();
    assert_eq!(so.fx_rate_to_functional, dec("1.10"));

    // 2. Explicit negative (SAP indirect quote -150.00) or zero WKURS rejected at parse.
    for bad_wkurs in ["-150.00", "0"] {
        let raw = format!(
            "EDI_DC40|DOCNUM=0000000000910103|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=A|RCVPRN=B|CREDAT=20260601|CRETIM=120000\n\
             E1EDK01|CURCY=JPY|BELNR=PO-BADFX|WKURS={bad_wkurs}|BSART=NB\n\
             E1EDKA1|PARVW=LF|PARTN=V1|NAME1=V\n\
             E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100|NETWR=100\n\
             E1EDP19|QUALF=002|IDTNR=P1"
        );
        assert!(
            SapIdoc::parse_auto(&raw).is_err(),
            "WKURS={bad_wkurs} must be rejected"
        );
    }

    // 3. Explicit non-positive PEINH rejected at parse.
    for bad_peinh in ["-100", "0"] {
        let raw = format!(
            "EDI_DC40|DOCNUM=0000000000910104|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=A|RCVPRN=B|CREDAT=20260601|CRETIM=120000\n\
             E1EDK01|CURCY=USD|BELNR=PO-BADPE|WKURS=1.00|BSART=NB\n\
             E1EDKA1|PARVW=LF|PARTN=V1|NAME1=V\n\
             E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI=500.00|PEINH={bad_peinh}|NETWR=50.00\n\
             E1EDP19|QUALF=002|IDTNR=P1"
        );
        assert!(
            SapIdoc::parse_auto(&raw).is_err(),
            "PEINH={bad_peinh} must be rejected"
        );
    }

    // 4. X12 850 CUR03 <= 0 rejected.
    for bad_cur in ["CUR*BY*USD*-5", "CUR*BY*EUR*0"] {
        let raw = format!(
            "ISA*00*          *00*          *ZZ*BUYER          *ZZ*SELLER         *260601*1200*U*00401*000000101*0*P*:~\
             GS*PO*BUYER*SELLER*20260601*1200*101*X*004010~\
             ST*850*0001~\
             BEG*00*NE*PO-BADCUR**20260601~\
             {bad_cur}~\
             PO1*1*5*EA*10.00*PE*BP*PART-1~\
             CTT*1~\
             SE*6*0001~\
             GE*1*101~\
             IEA*1*000000101~"
        );
        assert!(
            Edi850::parse(&raw).is_err(),
            "X12 850 with {bad_cur} must be rejected"
        );
    }
}

#[test]
fn regression_rt4_p9_p1_02_withholding_roundtrip_summary_allocation_and_mixed_rate_summary_tax() {
    let co = CompanyCode::new("MX01");
    let issue_dt = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();

    // 1. Edi810 round-trip preserves line-level withholding via TXI*WT.
    let inv = TaxInvoice {
        invoice_id: "INV-MX-WT-1".into(),
        company: co.clone(),
        series: "A".into(),
        folio: "1".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 7, 1),
        currency: Currency::MXN,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("Proveedor MX SA", "PMX010101AAA", "MX", "Monterrey", "NL"),
        buyer: sample_party("BOMCAD MX SA", "BMX020202BBB", "MX", "Monterrey", "NL"),
        payment_terms: "NET30".into(),
        payment_method: "EDI810".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-MX-1".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("SERV-ENG-01"),
            description: "Engineering Service".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("1000.00"),
            line_total: dec("1000.00"),
            commodity_code: None,
            tax_rate: dec("0.16"),
            tax_amount: dec("160.00"),
            tax_category: "S".into(),
            withholding_rate: dec("0.10"),
            withholding_amount: dec("100.00"),
        }],
        subtotal: dec("1000.00"),
        tax_total: dec("160.00"),
        withholding_total: dec("100.00"),
        grand_total: dec("1060.00"),
        reference_po: Some("PO-MX-1".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let edi = Edi810::from_tax_invoice(&inv, None);
    let raw = edi.serialize(&X12EnvelopeConfig::default()).unwrap();
    let (_, parsed) = Edi810::parse(&raw).unwrap();
    let rt = parsed[0].to_tax_invoice(co.clone()).unwrap();
    assert_eq!(rt.withholding_total, dec("100.00"));
    assert_eq!(rt.lines[0].withholding_amount, dec("100.00"));
    assert_eq!(rt.lines[0].withholding_rate, dec("0.10"));

    // 2. Inbound X12 810 with summary-only TXI*WT allocates proportionally onto lines.
    let summary_wt_810 = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000102*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*102*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-WT-SUM*20260525*PO-WT-1***DI~\
        CUR*SE*MXN*1.00~\
        N1*SE*Proveedor MX SA*92*PMX010101AAA~\
        N1*BT*BOMCAD MX SA*92*BMX020202BBB~\
        IT1*1*1*EA*600.00**BP*PART-1~\
        IT1*2*1*EA*400.00**BP*PART-2~\
        TDS*106000~\
        TXI*VA*160.00*16~\
        TXI*WT*100.00*10~\
        SE*11*0001~\
        GE*1*102~\
        IEA*1*000000102~";
    let (_, wt_docs) = Edi810::parse(summary_wt_810).unwrap();
    let wt_inv = wt_docs[0].to_tax_invoice(co.clone()).unwrap();
    assert_eq!(wt_inv.withholding_total, dec("100.00"));
    assert_eq!(wt_inv.lines[0].withholding_amount, dec("60.00"));
    assert_eq!(wt_inv.lines[1].withholding_amount, dec("40.00"));

    // 3. Inbound SAP INVOIC02 with summary-only E1EDS01(012) allocates withholding onto lines.
    let idoc_wt = "\
EDI_DC40|DOCNUM=0000000000910201|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=MX-V|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=MXN|BELNR=INV-IDOC-WT|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDK04|MWSKZ=V1|MSATZ=16|MWSBT=160.00
E1EDKA1|PARVW=RS|PARTN=V1|NAME1=Proveedor MX SA|LAND1=MX|STRAS=Av 1|ORT01=Monterrey|PSTLZ=64000
E1EDKA1|PARVW=RE|PARTN=B1|NAME1=BOMCAD MX SA|LAND1=MX|STRAS=Av 2|ORT01=Monterrey|PSTLZ=64000
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=600.00|NETWR=600.00
E1EDP19|QUALF=002|IDTNR=PART-1
E1EDP01|POSEX=000020|MENGE=1|MENEE=EA|VPREI=400.00|NETWR=400.00
E1EDP19|QUALF=002|IDTNR=PART-2
E1EDS01|SUMID=010|SUMME=1000.00
E1EDS01|SUMID=005|SUMME=160.00
E1EDS01|SUMID=012|SUMME=100.00
E1EDS01|SUMID=011|SUMME=1060.00";
    let SapIdoc::Invoic02(idoc_wt_doc) = SapIdoc::parse_auto(idoc_wt).unwrap() else {
        panic!("expected INVOIC02");
    };
    let idoc_wt_inv = idoc_wt_doc.to_tax_invoice(co).unwrap();
    assert_eq!(idoc_wt_inv.withholding_total, dec("100.00"));
    assert_eq!(idoc_wt_inv.lines[0].withholding_amount, dec("60.00"));
    assert_eq!(idoc_wt_inv.lines[1].withholding_amount, dec("40.00"));

    // 4. Mixed-rate invoice (Line 1: 0% exempt "E", Line 2: 19% VAT "S" $19) must NOT emit 0% Exempt summary tax.
    let mixed_inv = TaxInvoice {
        invoice_id: "INV-MIX-TAX".into(),
        company: CompanyCode::new("DE01"),
        series: "RE".into(),
        folio: "1".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 7, 1),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("DE Supplier GmbH", "DE123456789", "DE", "Munich", "BY"),
        buyer: sample_party("DE Buyer AG", "DE987654321", "DE", "Berlin", "BE"),
        payment_terms: "NET30".into(),
        payment_method: "SEPA".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-DE-1".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("EXEMPT-ITEM"),
                description: "Exempt".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: dec("100.00"),
                commodity_code: None,
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                tax_category: "E".into(),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("VAT-ITEM"),
                description: "Taxable 19%".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: dec("100.00"),
                commodity_code: None,
                tax_rate: dec("0.19"),
                tax_amount: dec("19.00"),
                tax_category: "S".into(),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: dec("200.00"),
        tax_total: dec("19.00"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("219.00"),
        reference_po: Some("PO-DE-1".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let edi_mix = Edi810::from_tax_invoice(&mixed_inv, None);
    assert_eq!(edi_mix.summary_taxes.len(), 1);
    assert_eq!(edi_mix.summary_taxes[0].percent, Some(dec("19")));
    assert_eq!(edi_mix.summary_taxes[0].amount, dec("19.00"));
    assert_ne!(edi_mix.summary_taxes[0].tax_category.as_deref(), Some("E"));

    let idoc_mix = Invoic02Idoc::from_tax_invoice(
        &mixed_inv,
        EdiDc40::new("910202", "INVOIC02", "INVOIC", d(2026, 6, 1)),
    );
    assert_eq!(idoc_mix.taxes.len(), 1);
    assert_eq!(idoc_mix.taxes[0].msatz, dec("19"));
    assert_eq!(idoc_mix.taxes[0].mwsbt, dec("19.00"));
}

#[tokio::test]
async fn regression_rt4_p9_p1_03_multicurrency_minor_units_kwd_jpy_and_odata() {
    let issue_dt = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();
    let kwd = Currency::new("KWD").unwrap();

    // 1. KWD (3dp) Edi810 round-trips 100.125 and 100.121 without 2dp truncation.
    for amt_str in ["100.125", "100.121"] {
        let amt = dec(amt_str);
        let inv = TaxInvoice {
            invoice_id: format!("INV-KWD-{amt_str}"),
            company: CompanyCode::new("KW01"),
            series: "A".into(),
            folio: "1".into(),
            kind: InvoiceKind::Standard,
            issue_datetime: issue_dt,
            due_date: d(2026, 7, 1),
            currency: kwd,
            fx_rate_to_functional: Decimal::ONE,
            seller: sample_party("Kuwait Parts", "KW12345", "KW", "Kuwait City", ""),
            buyer: sample_party("BOMCAD KW", "KW99999", "KW", "Kuwait City", ""),
            payment_terms: "NET30".into(),
            payment_method: "EDI810".into(),
            payment_form: "30".into(),
            buyer_reference: Some("PO-KW-1".into()),
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("VALVE-KW"),
                description: "Valve".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: amt,
                line_total: amt,
                commodity_code: None,
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                tax_category: "Z".into(),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: amt,
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: amt,
            reference_po: Some("PO-KW-1".into()),
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        };
        let raw = Edi810::from_tax_invoice(&inv, None)
            .serialize(&X12EnvelopeConfig::default())
            .unwrap();
        let (_, docs) = Edi810::parse(&raw).unwrap();
        let rt = docs[0].to_tax_invoice(CompanyCode::new("KW01")).unwrap();
        assert_eq!(rt.grand_total, amt, "KWD grand_total must round-trip exactly");
        assert_eq!(rt.subtotal, amt);
    }

    // 2. 3-line JPY (0dp) INVOIC02 (333+333+334=1000, line tax 33+33+33=99, header tax 100) succeeds.
    let jpy_idoc = "\
EDI_DC40|DOCNUM=0000000000910301|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=JP-V|RCVPRN=BOMCAD|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=JPY|BELNR=INV-JPY-1|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDK04|MWSKZ=V1|MSATZ=10|MWSBT=100
E1EDKA1|PARVW=RS|PARTN=V-JP|NAME1=Tokyo Servo KK|LAND1=JP|STRAS=1-1|ORT01=Tokyo|PSTLZ=100-0001
E1EDKA1|PARVW=RE|PARTN=B-JP|NAME1=BOMCAD JP|LAND1=JP|STRAS=2-2|ORT01=Osaka|PSTLZ=530-0001
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=333|NETWR=333
E1EDP04|MWSKZ=V1|MSATZ=10|MWSBT=33
E1EDP19|QUALF=002|IDTNR=JP-1
E1EDP01|POSEX=000020|MENGE=1|MENEE=EA|VPREI=333|NETWR=333
E1EDP04|MWSKZ=V1|MSATZ=10|MWSBT=33
E1EDP19|QUALF=002|IDTNR=JP-2
E1EDP01|POSEX=000030|MENGE=1|MENEE=EA|VPREI=334|NETWR=334
E1EDP04|MWSKZ=V1|MSATZ=10|MWSBT=33
E1EDP19|QUALF=002|IDTNR=JP-3
E1EDS01|SUMID=010|SUMME=1000
E1EDS01|SUMID=005|SUMME=100
E1EDS01|SUMID=011|SUMME=1100";
    let SapIdoc::Invoic02(jpy_doc) = SapIdoc::parse_auto(jpy_idoc).unwrap() else {
        panic!("expected INVOIC02");
    };
    let jpy_inv = jpy_doc
        .to_tax_invoice(CompanyCode::new("JP01"))
        .expect("valid JPY 1-yen tax rounding must succeed");
    assert_eq!(jpy_inv.subtotal, dec("1000"));
    assert_eq!(jpy_inv.tax_total, dec("100"));
    assert_eq!(
        jpy_inv.lines.iter().map(|l| l.tax_amount).sum::<Decimal>(),
        dec("100")
    );
    assert_eq!(jpy_inv.grand_total, dec("1100"));
    assert_eq!(
        jpy_inv.subtotal + jpy_inv.tax_total - jpy_inv.withholding_total,
        jpy_inv.grand_total
    );

    // 3. ODataDataset::from_s4_extract preserves KWD (3dp) and JPY (0dp) EKPO net amounts.
    let mut s4 = S4Extract::new(ErpOrigin::SapS4Hana);
    s4.ekko.push(EkkoRow {
        ebeln: "PO-KWD-1".into(),
        bukrs: "KW01".into(),
        lifnr: "V-KW".into(),
        waers: "KWD".into(),
        bedat: Some(d(2026, 6, 1)),
    });
    s4.ekpo.push(EkpoRow {
        ebeln: "PO-KWD-1".into(),
        ebelp: "00010".into(),
        matnr: "VALVE-KW".into(),
        werks: "KW-01".into(),
        menge: dec("1"),
        netpr: dec("100.125"),
        knttp: String::new(),
        ps_psp_pnr: String::new(),
        meins: "EA".into(),
    });
    s4.ekko.push(EkkoRow {
        ebeln: "PO-JPY-1".into(),
        bukrs: "JP01".into(),
        lifnr: "V-JP".into(),
        waers: "JPY".into(),
        bedat: Some(d(2026, 6, 1)),
    });
    s4.ekpo.push(EkpoRow {
        ebeln: "PO-JPY-1".into(),
        ebelp: "00010".into(),
        matnr: "SERVO-JP".into(),
        werks: "JP-01".into(),
        menge: dec("3"),
        netpr: dec("333.4"),
        knttp: String::new(),
        ps_psp_pnr: String::new(),
        meins: "EA".into(),
    });
    let app = odata_router(Arc::new(ODataDataset::from_s4_extract(&s4)));
    let (st, _, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder?$expand=to_PurchaseOrderItem",
    )
    .await;
    assert_eq!(st, StatusCode::OK, "body={body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let arr = v["value"].as_array().unwrap();
    let po_kwd = arr.iter().find(|p| p["PurchaseOrder"] == "PO-KWD-1").unwrap();
    assert_eq!(po_kwd["TotalNetAmount"].as_str(), Some("100.125"));
    assert_eq!(
        po_kwd["to_PurchaseOrderItem"][0]["NetPriceAmount"].as_str(),
        Some("100.125")
    );
    let po_jpy = arr.iter().find(|p| p["PurchaseOrder"] == "PO-JPY-1").unwrap();
    assert_eq!(po_jpy["TotalNetAmount"].as_str(), Some("1000"));
}

#[test]
fn regression_rt4_p9_p1_04_x12_delimiter_injection_and_duplicate_or_misordered_segments_rejected() {
    let issue_dt = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();

    // 1. Delimiter injection in element values (invoice_number / description) rejected on serialize.
    let inv = TaxInvoice {
        invoice_id: "INV-1*20260401*PO-1***CR".into(),
        company: CompanyCode::new("US01"),
        series: "A".into(),
        folio: "1".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 7, 1),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("Seller Inc", "11-1111111", "US", "Austin", "TX"),
        buyer: sample_party("Buyer Inc", "22-2222222", "US", "Austin", "TX"),
        payment_terms: "NET30".into(),
        payment_method: "EDI810".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-1".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("P-1"),
            description: "M6*20 Screw".into(),
            quantity: dec("1"),
            unit: Unit::Ea,
            unit_price: dec("10.00"),
            line_total: dec("10.00"),
            commodity_code: None,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            tax_category: "Z".into(),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("10.00"),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec("10.00"),
        reference_po: Some("PO-1".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let err = Edi810::from_tax_invoice(&inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap_err();
    assert!(matches!(err, WireError::X12Envelope(_)), "unexpected error: {err:?}");

    // 2. Duplicate BIG, duplicate TDS, and IT1 after TDS rejected.
    let dup_big = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000104*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*104*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-1*20260525*PO-1***DI~\
        BIG*20260601*INV-1*20260525*PO-1***CR~\
        IT1*1*1*EA*10.00**BP*P1~\
        TDS*1000~\
        SE*6*0001~\
        GE*1*104~\
        IEA*1*000000104~";
    assert!(Edi810::parse(dup_big).is_err(), "duplicate BIG must be rejected");

    let dup_tds = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000105*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*105*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-1*20260525*PO-1***DI~\
        IT1*1*1*EA*10.00**BP*P1~\
        TDS*1000~\
        TDS*500~\
        SE*6*0001~\
        GE*1*105~\
        IEA*1*000000105~";
    assert!(Edi810::parse(dup_tds).is_err(), "duplicate TDS must be rejected");

    let it1_after_tds = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000106*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*106*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-1*20260525*PO-1***DI~\
        IT1*1*1*EA*10.00**BP*P1~\
        TDS*2000~\
        IT1*2*1*EA*10.00**BP*P2~\
        SE*6*0001~\
        GE*1*106~\
        IEA*1*000000106~";
    assert!(Edi810::parse(it1_after_tds).is_err(), "IT1 after TDS must be rejected");

    let dup_beg = "\
        ISA*00*          *00*          *ZZ*BUYER          *ZZ*SELLER         *260601*1200*U*00401*000000107*0*P*:~\
        GS*PO*BUYER*SELLER*20260601*1200*107*X*004010~\
        ST*850*0001~\
        BEG*00*NE*PO-1**20260601~\
        BEG*00*NE*PO-2**20260601~\
        PO1*1*1*EA*10.00*PE*BP*P1~\
        CTT*1~\
        SE*6*0001~\
        GE*1*107~\
        IEA*1*000000107~";
    assert!(Edi850::parse(dup_beg).is_err(), "duplicate BEG must be rejected");
}

#[test]
fn regression_rt4_p9_p1_05_x12_vp_before_bp_crlf_unit_sec_and_sotpi_856() {
    let issue_dt = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();

    // 1. VP before BP in IT1 selects buyer part ID (BP).
    let vp_then_bp = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000108*0*P*:~\
        GS*IN*SELLER*BUYER*20260601*1200*108*X*004010~\
        ST*810*0001~\
        BIG*20260601*INV-VPBP*20260525*PO-1***DI~\
        CUR*SE*USD*1.00~\
        N1*SE*Supplier Inc*92*11-111~\
        N1*BT*Buyer Inc*92*22-222~\
        IT1*1*10*EA*25.00*PE*VP*SUP-SKU-99*BP*VT-BOLT-M6~\
        TDS*25000~\
        SE*8*0001~\
        GE*1*108~\
        IEA*1*000000108~";
    let (_, docs) = Edi810::parse(vp_then_bp).unwrap();
    assert_eq!(docs[0].lines[0].part_id, PartId::new("VT-BOLT-M6"));

    // 2. CRLF X12 (segment: '\r', line_breaks: true) self-roundtrips cleanly.
    let cfg = X12EnvelopeConfig {
        delimiters: X12Delimiters {
            element: '*',
            component: ':',
            segment: '\r',
            repetition: '^',
            line_breaks: true,
        },
        ..Default::default()
    };
    let crlf_raw = docs[0].serialize(&cfg).unwrap();
    let (_, crlf_parsed) = Edi810::parse(&crlf_raw).expect("CRLF X12 must round-trip");
    assert_eq!(crlf_parsed[0].invoice_number, "INV-VPBP");

    // 3. Unit::Sec round-trips cleanly via X12 code "03".
    let sec_inv = TaxInvoice {
        invoice_id: "INV-SEC-1".into(),
        company: CompanyCode::new("US01"),
        series: "A".into(),
        folio: "1".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 7, 1),
        currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("Seller", "11-1", "US", "Austin", "TX"),
        buyer: sample_party("Buyer", "22-2", "US", "Austin", "TX"),
        payment_terms: "NET30".into(),
        payment_method: "EDI810".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-SEC".into()),
        export_code: None,
        lines: vec![TaxInvoiceLine {
            line_no: 1,
            part_id: PartId::new("CYCLE-TIME"),
            description: "Machine seconds".into(),
            quantity: dec("120"),
            unit: Unit::Sec,
            unit_price: dec("0.50"),
            line_total: dec("60.00"),
            commodity_code: None,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            tax_category: "Z".into(),
            withholding_rate: Decimal::ZERO,
            withholding_amount: Decimal::ZERO,
        }],
        subtotal: dec("60.00"),
        tax_total: Decimal::ZERO,
        withholding_total: Decimal::ZERO,
        grand_total: dec("60.00"),
        reference_po: Some("PO-SEC".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };
    let sec_raw = Edi810::from_tax_invoice(&sec_inv, None)
        .serialize(&X12EnvelopeConfig::default())
        .unwrap();
    let (_, sec_parsed) = Edi810::parse(&sec_raw).expect("Unit::Sec must round-trip");
    assert_eq!(sec_parsed[0].lines[0].unit, Unit::Sec);

    // 4. Standard SOTPI 856 (S -> O -> T -> P -> I) parses cleanly and selects BP over VP in LIN.
    let sotpi_856 = "\
        ISA*00*          *00*          *ZZ*SELLER         *ZZ*BUYER          *260601*1200*U*00401*000000109*0*P*:~\
        GS*SH*SELLER*BUYER*20260601*1200*109*X*004010~\
        ST*856*0001~\
        BSN*00*ASN-SOTPI-1*20260601*1200~\
        HL*1**S*1~\
        HL*2*1*O*1~\
        PRF*PO-SOTPI-1***20260525~\
        HL*3*2*T*1~\
        MAN*GM*00000000000000000111~\
        HL*4*3*P*1~\
        MAN*GM*00000000000000000222~\
        HL*5*4*I*0~\
        LIN*1*VP*SUP-SKU-99*BP*VT-BOLT-M6~\
        SN1**10*EA~\
        CTT*5~\
        SE*14*0001~\
        GE*1*109~\
        IEA*1*000000109~";
    let (_, asns) = Edi856::parse(sotpi_856).expect("SOTPI 856 must parse cleanly");
    assert_eq!(asns[0].shipment.orders.len(), 1);
    assert_eq!(asns[0].shipment.orders[0].packs.len(), 2);
    assert_eq!(asns[0].shipment.orders[0].packs[1].items.len(), 1);
    assert_eq!(
        asns[0].shipment.orders[0].packs[1].items[0].part_id,
        PartId::new("VT-BOLT-M6")
    );
}

#[tokio::test]
async fn regression_rt4_p9_p1_06_odata_iso_date_boolean_predicates_dup_options_and_expand() {
    let ds = build_s4_dataset();
    let app = odata_router(ds);

    // 1. ISO Edm.Date literal filter on PostingDate works.
    let (st, _, body) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader?$filter=PostingDate%20ge%202026-04-01&$count=true",
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ISO Edm.Date filter must succeed: {body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v["@odata.count"].as_u64().unwrap() >= 1);

    // 2. Standalone Edm.Boolean predicate ($filter=IsPhantom and $filter=not IsPhantom).
    let (st_t, _, body_t) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=IsPhantom",
    )
    .await;
    assert_eq!(st_t, StatusCode::OK, "standalone boolean filter must succeed: {body_t}");
    let (st_f, _, body_f) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=not%20IsPhantom",
    )
    .await;
    assert_eq!(st_f, StatusCode::OK, "negated boolean filter must succeed: {body_f}");

    // 3. Duplicate system query options & empty $filter= return Err / HTTP 400.
    assert!(
        ODataQuery::parse("$filter=SalesOrganization eq 'US01'&$filter=SalesOrganization ne ''")
            .is_err(),
        "duplicate $filter must be rejected"
    );
    assert!(ODataQuery::parse("$top=1&$top=5").is_err(), "duplicate $top must be rejected");
    assert!(ODataQuery::parse("$filter=").is_err(), "empty $filter= must be rejected");

    let (st_dup, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$filter=SalesOrganization%20eq%20%27US01%27&$filter=SalesOrganization%20ne%20%27%27",
    )
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);

    // 4. Unknown $expand target returns HTTP 400 on both collection and single entity.
    let (st_exp_col, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$expand=NoSuchNav",
    )
    .await;
    assert_eq!(st_exp_col, StatusCode::BAD_REQUEST);

    let (st_exp_one, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product(%27VT-INV-400V%27)?$expand=NoSuchNav",
    )
    .await;
    assert_eq!(st_exp_one, StatusCode::BAD_REQUEST);
}

// ============================================================================
// Pass 10 Regressions (RT4-P10-P0-01 .. RT4-P10-P1-09)
// ============================================================================

#[test]
fn regression_rt4_p10_p0_01_tax_invoice_to_vendor_invoice_rejects_credit_notes_and_bad_fx() {
    let cfg = X12EnvelopeConfig::default();

    // 1. X12 810 Credit Note (BIG07='CR' and 'CN') -> tax_invoice_to_vendor_invoice MUST fail.
    for code in ["CR", "CN"] {
        let raw_cn = X12Interchange::single_transaction(
            &cfg,
            "IN",
            "810",
            vec![
                bomcad_wire::X12Segment::new(
                    "BIG",
                    vec![
                        "20260601".into(),
                        format!("CN-X12-{code}"),
                        "20260520".into(),
                        "PO-CN-1".into(),
                        String::new(),
                        String::new(),
                        code.into(),
                    ],
                ),
                bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "EUR".into()]),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec![
                        "1".into(),
                        "5".into(),
                        "EA".into(),
                        "100.00".into(),
                        "PE".into(),
                        "BP".into(),
                        "PART-CN".into(),
                    ],
                ),
                bomcad_wire::X12Segment::new("TDS", vec!["50000".into()]),
            ],
        )
        .serialize()
        .unwrap();
        let (_, docs) = Edi810::parse(&raw_cn).unwrap();
        let cn_tax = docs[0].to_tax_invoice(CompanyCode::new("DE01")).unwrap();
        assert_eq!(cn_tax.kind, InvoiceKind::CreditNote);
        let err = tax_invoice_to_vendor_invoice(
            &cn_tax,
            VendorId::new("V-EU"),
            Currency::EUR,
            d(2026, 6, 2),
        )
        .expect_err("CreditNote must not convert to payable VendorInvoice");
        assert!(matches!(err, WireError::X12Parse(_)), "{err:?}");
    }

    // 2. SAP INVOIC02 Credit Memo (BSART='CRME') -> tax_invoice_to_vendor_invoice MUST fail.
    let idoc_cn_flat = "\
EDI_DC40|DOCNUM=0000000000920001|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V-EU|RCVPRN=DE01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=EUR|BELNR=CN-IDOC-1|WKURS=1.00|BSART=CRME
E1EDK02|QUALF=001|BELNR=PO-CN-1
E1EDK03|IDDAT=012|DATUM=20260601
E1EDP01|POSEX=000010|MENGE=5|MENEE=EA|VPREI=100.00|NETWR=500.00
E1EDP19|QUALF=001|IDTNR=PART-CN|KTEXT=Credit Item
E1EDS01|SUMID=011|SUMME=500.00";
    let SapIdoc::Invoic02(idoc_cn) = SapIdoc::parse_auto(idoc_cn_flat).unwrap() else {
        panic!("expected INVOIC02");
    };
    let cn_tax_idoc = idoc_cn.to_tax_invoice(CompanyCode::new("DE01")).unwrap();
    assert_eq!(cn_tax_idoc.kind, InvoiceKind::CreditNote);
    assert!(matches!(
        tax_invoice_to_vendor_invoice(
            &cn_tax_idoc,
            VendorId::new("V-EU"),
            Currency::EUR,
            d(2026, 6, 2),
        ),
        Err(WireError::X12Parse(_))
    ));

    // 3. Standard invoice with non-positive FX or same-currency non-1.0 FX MUST fail.
    let mut std_inv = cn_tax_idoc;
    std_inv.kind = InvoiceKind::Standard;
    std_inv.currency = Currency::EUR;

    for bad_fx in [Decimal::ZERO, dec("-1.10")] {
        std_inv.fx_rate_to_functional = bad_fx;
        assert!(
            matches!(
                tax_invoice_to_vendor_invoice(
                    &std_inv,
                    VendorId::new("V-EU"),
                    Currency::USD,
                    d(2026, 6, 2),
                ),
                Err(WireError::X12Parse(_))
            ),
            "fx_rate_to_functional={bad_fx} must be rejected"
        );
    }

    std_inv.fx_rate_to_functional = dec("1.25");
    assert!(
        matches!(
            tax_invoice_to_vendor_invoice(
                &std_inv,
                VendorId::new("V-EU"),
                Currency::EUR,
                d(2026, 6, 2),
            ),
            Err(WireError::X12Parse(_))
        ),
        "same-currency EUR with fx_rate=1.25 must be rejected"
    );

    // 4. Valid standard invoice with matching FX (1.00 same-currency, 1.10 foreign) succeeds.
    let foreign_vi = tax_invoice_to_vendor_invoice(
        &std_inv,
        VendorId::new("V-EU"),
        Currency::USD,
        d(2026, 6, 2),
    )
    .expect("valid EUR->USD fx=1.25 must succeed");
    assert_eq!(foreign_vi.fx_rate_to_functional, dec("1.25"));

    std_inv.fx_rate_to_functional = Decimal::ONE;
    let same_ccy_vi = tax_invoice_to_vendor_invoice(
        &std_inv,
        VendorId::new("V-EU"),
        Currency::EUR,
        d(2026, 6, 2),
    )
    .expect("valid EUR->EUR fx=1 must succeed");
    assert_eq!(same_ccy_vi.fx_rate_to_functional, Decimal::ONE);
}

#[test]
fn regression_rt4_p10_p0_02_invoic02_and_x12_810_balanced_totals_and_minor_unit_tax_rounding() {
    let cfg = X12EnvelopeConfig::default();

    // 1. X12 810 3-line USD (33.33*3=99.99, line TXI 0.33*3=0.99, summary TXI 1.00, TDS*10100)
    //    MUST be rejected (99.99 + 1.00 != 101.00; no stacked grand_total tolerance).
    let build_3line_810 = |tds: &str| {
        X12Interchange::single_transaction(
            &cfg,
            "IN",
            "810",
            vec![
                bomcad_wire::X12Segment::new(
                    "BIG",
                    vec!["20260601".into(), "INV-RND-810".into(), "20260525".into(), "PO-RND".into()],
                ),
                bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec!["1".into(), "1".into(), "EA".into(), "33.33".into(), "PE".into(), "BP".into(), "P1".into()],
                ),
                bomcad_wire::X12Segment::new("TXI", vec!["TX".into(), "0.33".into(), "1".into()]),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec!["2".into(), "1".into(), "EA".into(), "33.33".into(), "PE".into(), "BP".into(), "P2".into()],
                ),
                bomcad_wire::X12Segment::new("TXI", vec!["TX".into(), "0.33".into(), "1".into()]),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec!["3".into(), "1".into(), "EA".into(), "33.33".into(), "PE".into(), "BP".into(), "P3".into()],
                ),
                bomcad_wire::X12Segment::new("TXI", vec!["TX".into(), "0.33".into(), "1".into()]),
                bomcad_wire::X12Segment::new("TDS", vec![tds.into()]),
                bomcad_wire::X12Segment::new("TXI", vec!["TX".into(), "1.00".into(), "1".into()]),
            ],
        )
        .serialize()
        .unwrap()
    };

    let (_, docs_unbal) = Edi810::parse(&build_3line_810("10100")).unwrap();
    assert!(
        matches!(
            docs_unbal[0].to_tax_invoice(CompanyCode::new("US01")),
            Err(WireError::X12Parse(_))
        ),
        "stacked 1-cent grand_total drift (99.99 + 1.00 != 101.00) must be rejected"
    );

    // Balanced TDS*10099 accepts the 1-cent tax rounding delta AND adjusts line 3 so lines sum to 1.00.
    let (_, docs_bal) = Edi810::parse(&build_3line_810("10099")).unwrap();
    let inv_bal = docs_bal[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("balanced 1-cent tax rounding must succeed");
    assert_eq!(inv_bal.subtotal, dec("99.99"));
    assert_eq!(inv_bal.tax_total, dec("1.00"));
    assert_eq!(inv_bal.grand_total, dec("100.99"));
    assert_eq!(
        inv_bal.lines.iter().map(|l| l.tax_amount).sum::<Decimal>(),
        dec("1.00")
    );
    assert_eq!(inv_bal.lines[2].tax_amount, dec("0.34"));
    assert_eq!(
        inv_bal.subtotal + inv_bal.tax_total - inv_bal.withholding_total,
        inv_bal.grand_total
    );

    // 2. Unrounded E1EDK04(MWSBT=100.4) on JPY (0dp) rounds cleanly to 100, keeping TaxInvoice balanced;
    //    MWSBT=100.6 rounds to 101 and fails against E1EDS01(011)=1100.
    let jpy_unrounded_base = "\
EDI_DC40|DOCNUM=0000000000920002|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=JP-V|RCVPRN=JP01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=JPY|BELNR=INV-JPY-RND|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDK04|MWSKZ=V1|MSATZ=10|MWSBT=100.4
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=1000|NETWR=1000
E1EDP19|QUALF=001|IDTNR=JP-PART|KTEXT=Servo
E1EDS01|SUMID=010|SUMME=1000
E1EDS01|SUMID=011|SUMME=1100";
    let SapIdoc::Invoic02(jpy_doc_4) = SapIdoc::parse_auto(jpy_unrounded_base).unwrap() else {
        panic!("expected INVOIC02");
    };
    let jpy_inv_4 = jpy_doc_4
        .to_tax_invoice(CompanyCode::new("JP01"))
        .expect("JPY 100.4 rounds to 100 and balances with 1100");
    assert_eq!(jpy_inv_4.subtotal, dec("1000"));
    assert_eq!(jpy_inv_4.tax_total, dec("100"));
    assert_eq!(jpy_inv_4.lines[0].tax_amount, dec("100"));
    assert_eq!(jpy_inv_4.grand_total, dec("1100"));
    assert_eq!(
        jpy_inv_4.subtotal + jpy_inv_4.tax_total - jpy_inv_4.withholding_total,
        jpy_inv_4.grand_total
    );

    let jpy_unrounded_6 = jpy_unrounded_base.replace("MWSBT=100.4", "MWSBT=100.6");
    let SapIdoc::Invoic02(jpy_doc_6) = SapIdoc::parse_auto(&jpy_unrounded_6).unwrap() else {
        panic!("expected INVOIC02");
    };
    assert!(
        matches!(
            jpy_doc_6.to_tax_invoice(CompanyCode::new("JP01")),
            Err(WireError::IdocParse(_))
        ),
        "JPY 100.6 rounds to 101 which must not balance with grand_total=1100"
    );

    // 3. IDoc INVOIC02 1-cent line-vs-summary withholding rounding delta adjusts line withholding so sums match.
    let wh_round_idoc = "\
EDI_DC40|DOCNUM=0000000000920003|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=MX-V|RCVPRN=MX01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=MXN|BELNR=INV-WH-RND|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=33.33|NETWR=33.33
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item 1
E1EDP26|QUALF=005|BETRG=0.33
E1EDP01|POSEX=000020|MENGE=1|MENEE=EA|VPREI=33.33|NETWR=33.33
E1EDP19|QUALF=001|IDTNR=P2|KTEXT=Item 2
E1EDP26|QUALF=005|BETRG=0.33
E1EDP01|POSEX=000030|MENGE=1|MENEE=EA|VPREI=33.34|NETWR=33.34
E1EDP19|QUALF=001|IDTNR=P3|KTEXT=Item 3
E1EDP26|QUALF=005|BETRG=0.33
E1EDS01|SUMID=010|SUMME=100.00
E1EDS01|SUMID=012|SUMME=1.00
E1EDS01|SUMID=011|SUMME=99.00";
    let SapIdoc::Invoic02(wh_doc) = SapIdoc::parse_auto(wh_round_idoc).unwrap() else {
        panic!("expected INVOIC02");
    };
    let wh_inv = wh_doc.to_tax_invoice(CompanyCode::new("MX01")).unwrap();
    assert_eq!(wh_inv.withholding_total, dec("1.00"));
    assert_eq!(
        wh_inv
            .lines
            .iter()
            .map(|l| l.withholding_amount)
            .sum::<Decimal>(),
        dec("1.00")
    );
    assert_eq!(wh_inv.lines[2].withholding_amount, dec("0.34"));
    assert_eq!(
        wh_inv.subtotal + wh_inv.tax_total - wh_inv.withholding_total,
        wh_inv.grand_total
    );
}

#[test]
fn regression_rt4_p10_p0_03_orders05_to_purchase_order_validates_netwr_sign_and_reconciliation() {
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("edi-po");
    let defaults = PoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("VEND-1"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
    };

    let build_po_idoc = |belnr: &str, vprei: &str, netwr: &str| {
        format!(
            "EDI_DC40|DOCNUM=0000000000920010|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=BOMCAD|RCVPRN=VEND-1|CREDAT=20260601|CRETIM=120000\n\
             E1EDK01|CURCY=USD|BELNR={belnr}|WKURS=1.00|BSART=NB\n\
             E1EDKA1|PARVW=LF|PARTN=VEND-1|NAME1=Acme Supply\n\
             E1EDP01|POSEX=000010|MENGE=10|MENEE=EA|VPREI={vprei}|NETWR={netwr}\n\
             E1EDP19|QUALF=001|IDTNR=PART-PO-1|KTEXT=Widget"
        )
    };

    // 1. VPREI=0 with NETWR=50000.00 -> rejected
    let SapIdoc::Orders05(zero_price_forged) =
        SapIdoc::parse_auto(&build_po_idoc("PO-BAD-1", "0", "50000.00")).unwrap()
    else {
        panic!("expected ORDERS05");
    };
    assert!(matches!(
        zero_price_forged.to_purchase_order(&defaults, &actor, &store, "wire-test"),
        Err(WireError::IdocParse(_))
    ));

    // 2. Negative NETWR=-50000.00 -> rejected
    let SapIdoc::Orders05(neg_netwr) =
        SapIdoc::parse_auto(&build_po_idoc("PO-BAD-2", "100", "-50000.00")).unwrap()
    else {
        panic!("expected ORDERS05");
    };
    assert!(matches!(
        neg_netwr.to_purchase_order(&defaults, &actor, &store, "wire-test"),
        Err(WireError::IdocParse(_))
    ));

    // 3. Mismatched NETWR=500.00 vs 10*100=1000.00 -> rejected
    let SapIdoc::Orders05(mismatch_netwr) =
        SapIdoc::parse_auto(&build_po_idoc("PO-BAD-3", "100", "500.00")).unwrap()
    else {
        panic!("expected ORDERS05");
    };
    assert!(matches!(
        mismatch_netwr.to_purchase_order(&defaults, &actor, &store, "wire-test"),
        Err(WireError::IdocParse(_))
    ));

    // 4. Reconciled NETWR=1000.00 and omitted NETWR=0 succeed.
    let SapIdoc::Orders05(ok_exact) =
        SapIdoc::parse_auto(&build_po_idoc("PO-OK-1", "100", "1000.00")).unwrap()
    else {
        panic!("expected ORDERS05");
    };
    let po_ok = ok_exact
        .to_purchase_order(&defaults, &actor, &store, "wire-test")
        .expect("reconciled ORDERS05 PO must succeed");
    assert_eq!(po_ok.lines[0].unit_price, dec("100"));

    let SapIdoc::Orders05(ok_omitted) =
        SapIdoc::parse_auto(&build_po_idoc("PO-OK-2", "100", "0")).unwrap()
    else {
        panic!("expected ORDERS05");
    };
    ok_omitted
        .to_purchase_order(&defaults, &actor, &store, "wire-test")
        .expect("ORDERS05 PO with omitted NETWR=0 must succeed");
}

#[test]
fn regression_rt4_p10_p1_01_odata_query_apply_validates_expand_fields() {
    let app_q = ODataQuery::parse("$expand=NoSuchNav").unwrap();
    let empty_items: Vec<Value> = Vec::new();

    // Direct ODataQuery::apply MUST reject unknown $expand targets on both empty and non-empty slices.
    assert!(matches!(
        app_q.apply(&empty_items, &["to_Plant"]),
        Err(WireError::ODataQuery(_))
    ));

    let sample_products = vec![json!({ "Product": "P-1", "to_Plant": [] })];
    assert!(matches!(
        app_q.apply(&sample_products, &["to_Plant"]),
        Err(WireError::ODataQuery(_))
    ));

    // Valid $expand target and wildcard $expand=* succeed.
    let valid_q = ODataQuery::parse("$expand=to_Plant").unwrap();
    let (cnt, vals) = valid_q.apply(&sample_products, &["to_Plant"]).unwrap();
    assert_eq!(cnt, 1);
    assert!(vals[0].get("to_Plant").is_some());

    let star_q = ODataQuery::parse("$expand=*").unwrap();
    assert!(star_q.apply(&sample_products, &["to_Plant"]).is_ok());
}

#[tokio::test]
async fn regression_rt4_p10_p1_02_odata_filter_smuggling_non_bool_truthy_and_keyword_field_names() {
    let ds = build_s4_dataset();
    let app = odata_router(ds);

    // 1. Whitespace-prefixed duplicate/unsupported system options rejected.
    assert!(
        matches!(
            ODataQuery::parse(
                "$filter=SalesOrganization eq 'US01'&%20$filter=SalesOrganization eq 'DE01'"
            ),
            Err(WireError::ODataQuery(_))
        ),
        "whitespace-prefixed duplicate %20$filter must be rejected"
    );
    assert!(
        matches!(
            ODataQuery::parse("$top=1&%20$top=5"),
            Err(WireError::ODataQuery(_))
        ),
        "whitespace-prefixed duplicate %20$top must be rejected"
    );
    assert!(
        matches!(
            ODataQuery::parse("%20$bogus=1"),
            Err(WireError::ODataQuery(_))
        ),
        "whitespace-prefixed unsupported $ option must be rejected"
    );

    // 2. Non-boolean standalone/negated Truthy predicates rejected by HTTP, validate_schema_fields, and apply.
    let q_not_str = ODataQuery::parse("$filter=not SalesOrganization").unwrap();
    assert!(
        matches!(
            q_not_str.validate_schema_fields(&["SalesOrder", "SalesOrganization"]),
            Err(WireError::ODataQuery(_))
        ),
        "non-boolean Truthy predicate on SalesOrganization must fail schema validation"
    );
    let sample_so = vec![json!({ "SalesOrder": "SO-1", "SalesOrganization": "US01" })];
    assert!(
        matches!(
            q_not_str.apply(&sample_so, &["to_Item"]),
            Err(WireError::ODataQuery(_))
        ),
        "non-boolean Truthy predicate on SalesOrganization must fail ODataQuery::apply"
    );
    let (st_non_bool, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$filter=not%20SalesOrganization",
    )
    .await;
    assert_eq!(st_non_bool, StatusCode::BAD_REQUEST);

    // 3. Comparison operator keywords cannot be parsed as field names.
    for bad_filter in [
        "$filter=eq",
        "$filter=ne",
        "$filter=gt",
        "$filter=ge",
        "$filter=lt",
        "$filter=le",
        "$filter=not eq",
        "$filter=eq eq 'US01'",
        "$filter=contains(eq,'x')",
    ] {
        assert!(
            matches!(ODataQuery::parse(bad_filter), Err(WireError::ODataQuery(_))),
            "{bad_filter} must be rejected"
        );
    }

    // 4. Genuine Edm.Boolean field (IsPhantom) still succeeds.
    let (st_ok, _, _) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=not%20IsPhantom",
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);
}

#[tokio::test]
async fn regression_rt4_p10_p1_03_odata_post_sales_order_trims_keys_checks_items_total_and_location() {
    let ds = Arc::new(ODataDataset::new());
    let app = odata_router(ds);

    let post_so = |payload: Value| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder")
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
            (status, loc, String::from_utf8_lossy(&bytes).to_string())
        }
    };

    // 1. Padded identifier fields are trimmed on storage so $filter matches cleanly.
    let (st1, _, body1) = post_so(json!({
        "SalesOrder": " SO-TRIM-1 ",
        "SalesOrganization": " US01 ",
        "SoldToParty": " CUST-TRIM ",
        "Plant": " US-01 ",
        "TransactionCurrency": "USD",
        "to_Item": [{
            "SalesOrderItem": " 000010 ",
            "Material": " PART-1 ",
            "RequestedQuantity": 2,
            "RequestedQuantityUnit": " EA ",
            "UnitPrice": 50.00
        }]
    }))
    .await;
    assert_eq!(st1, StatusCode::CREATED, "{body1}");
    let v1: Value = serde_json::from_str(&body1).unwrap();
    assert_eq!(v1["SalesOrder"], "SO-TRIM-1");
    assert_eq!(v1["SalesOrganization"], "US01");
    assert_eq!(v1["SoldToParty"], "CUST-TRIM");
    assert_eq!(v1["Plant"], "US-01");
    assert_eq!(v1["to_Item"][0]["SalesOrderItem"], "000010");
    assert_eq!(v1["to_Item"][0]["Material"], "PART-1");

    let (st_flt, _, body_flt) = send_get(
        &app,
        "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$filter=SalesOrganization%20eq%20%27US01%27",
    )
    .await;
    assert_eq!(st_flt, StatusCode::OK);
    let vf: Value = serde_json::from_str(&body_flt).unwrap();
    assert_eq!(vf["value"].as_array().unwrap().len(), 1);

    // 2. Duplicate SalesOrderItem and whitespace-only SalesOrderItem return 400.
    let (st_dup, _, _) = post_so(json!({
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-1",
        "to_Item": [
            { "SalesOrderItem": "000010", "Material": "P1", "RequestedQuantity": 1, "NetAmount": 10.00 },
            { "SalesOrderItem": "000010", "Material": "P2", "RequestedQuantity": 1, "NetAmount": 10.00 }
        ]
    }))
    .await;
    assert_eq!(st_dup, StatusCode::BAD_REQUEST);

    let (st_ws_item, _, _) = post_so(json!({
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-1",
        "to_Item": [
            { "SalesOrderItem": "   ", "Material": "P1", "RequestedQuantity": 1, "NetAmount": 10.00 }
        ]
    }))
    .await;
    assert_eq!(st_ws_item, StatusCode::BAD_REQUEST);

    // 3. TotalNetAmount 1-cent drift (100.01 vs 100.00, and 0.01 on 0 lines) returns 400.
    let (st_drift, _, _) = post_so(json!({
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-1",
        "TotalNetAmount": "100.01",
        "to_Item": [
            { "Material": "P1", "RequestedQuantity": 1, "NetAmount": "100.00" }
        ]
    }))
    .await;
    assert_eq!(st_drift, StatusCode::BAD_REQUEST);

    let (st_zero_drift, _, _) = post_so(json!({
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-1",
        "TotalNetAmount": "0.01",
        "to_Item": []
    }))
    .await;
    assert_eq!(st_zero_drift, StatusCode::BAD_REQUEST);

    // 4. Explicit SalesOrder with '/' or control char returns 400; single-quote/reserved/non-ASCII
    //    emits valid Location that resolves with 200 OK when followed.
    for bad_id in ["SO'2026/1", "SO/2026", "SO\n2026", "SO\r\n1"] {
        let (st_bad_id, _, _) = post_so(json!({
            "SalesOrder": bad_id,
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-1",
            "to_Item": []
        }))
        .await;
        assert_eq!(st_bad_id, StatusCode::BAD_REQUEST, "id={bad_id:?} must fail");
    }

    let special_id = "SO'2026 #1 café";
    let (st_sp, loc_sp, body_sp) = post_so(json!({
        "SalesOrder": special_id,
        "SalesOrganization": "US01",
        "SoldToParty": "CUST-1",
        "to_Item": []
    }))
    .await;
    assert_eq!(st_sp, StatusCode::CREATED, "{body_sp}");
    let loc_uri = loc_sp.expect("Location header must be set");
    assert!(
        loc_uri.contains("SO''2026%20%231%20caf%C3%A9"),
        "Location must escape single quotes and percent-encode reserved/non-ASCII bytes: {loc_uri}"
    );
    let (st_follow, _, body_follow) = send_get(&app, &loc_uri).await;
    assert_eq!(st_follow, StatusCode::OK, "following Location {loc_uri} must return 200: {body_follow}");
    let followed: Value = serde_json::from_str(&body_follow).unwrap();
    assert_eq!(followed["SalesOrder"], special_id);
}

#[test]
fn regression_rt4_p10_p1_04_pricing_unit_divisor_x12_po1_it1_and_idoc_e1edp26_001() {
    let cfg = X12EnvelopeConfig::default();

    // 1. X12 850 PO105='TP' ($12.50 per 1,000 -> $0.0125/EA, 5000 EA = $62.50), plus HP/CP/TE and invalid QT.
    let raw_850 = X12Interchange::single_transaction(
        &cfg,
        "PO",
        "850",
        vec![
            bomcad_wire::X12Segment::new(
                "BEG",
                vec!["00".into(), "NE".into(), "PO-BASIS-1".into(), String::new(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["BY".into(), "USD".into()]),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "5000".into(), "EA".into(), "12.50".into(), "TP".into(), "BP".into(), "M3-SCREW".into()],
            ),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["2".into(), "200".into(), "EA".into(), "25.00".into(), "HP".into(), "BP".into(), "M3-NUT".into()],
            ),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["3".into(), "100".into(), "EA".into(), "15.00".into(), "CP".into(), "BP".into(), "M3-WASHER".into()],
            ),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["4".into(), "50".into(), "EA".into(), "20.00".into(), "TE".into(), "BP".into(), "M3-STUD".into()],
            ),
            bomcad_wire::X12Segment::new("CTT", vec!["4".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs_850) = Edi850::parse(&raw_850).unwrap();
    assert_eq!(docs_850[0].lines[0].unit_price, dec("0.0125"));
    assert_eq!(docs_850[0].lines[1].unit_price, dec("0.25"));
    assert_eq!(docs_850[0].lines[2].unit_price, dec("0.15"));
    assert_eq!(docs_850[0].lines[3].unit_price, dec("2"));

    let bad_basis_850 = raw_850.replace("*TP*", "*QT*");
    assert!(matches!(Edi850::parse(&bad_basis_850), Err(WireError::X12Parse(_))));

    // 2. X12 855 PO105='TP' also divides by 1000 and rejects unsupported codes.
    let raw_855 = X12Interchange::single_transaction(
        &cfg,
        "PR",
        "855",
        vec![
            bomcad_wire::X12Segment::new(
                "BAK",
                vec!["00".into(), "AC".into(), "PO-BASIS-1".into(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "5000".into(), "EA".into(), "12.50".into(), "TP".into(), "BP".into(), "M3-SCREW".into()],
            ),
            bomcad_wire::X12Segment::new("ACK", vec!["IA".into(), "5000".into(), "EA".into()]),
            bomcad_wire::X12Segment::new("CTT", vec!["1".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs_855) = Edi855::parse(&raw_855).unwrap();
    assert_eq!(docs_855[0].lines[0].unit_price, dec("0.0125"));
    assert!(matches!(
        Edi855::parse(&raw_855.replace("*TP*", "*QT*")),
        Err(WireError::X12Parse(_))
    ));

    // 3. Matching X12 810 with IT105='TP' and TDS*6250 ($62.50) reconciles cleanly!
    let raw_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260602".into(), "INV-TP-1".into(), "20260601".into(), "PO-BASIS-1".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "5000".into(), "EA".into(), "12.50".into(), "TP".into(), "BP".into(), "M3-SCREW".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["6250".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs_810) = Edi810::parse(&raw_810).unwrap();
    let inv_810 = docs_810[0].to_tax_invoice(CompanyCode::new("US01")).unwrap();
    assert_eq!(inv_810.lines[0].unit_price, dec("0.0125"));
    assert_eq!(inv_810.subtotal, dec("62.50"));
    assert_eq!(inv_810.grand_total, dec("62.50"));

    assert!(matches!(
        Edi810::parse(&raw_810.replace("*TP*", "*QT*")),
        Err(WireError::X12Parse(_))
    ));

    // 4. IDoc INVOIC02 VPREI=0|PEINH=1000|NETWR=62.50 with E1EDP26(001)=12.50 divides by PEINH.
    let idoc_peinh = "\
EDI_DC40|DOCNUM=0000000000920020|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V1|RCVPRN=US01|CREDAT=20260602|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-PEINH-1|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260602
E1EDP01|POSEX=000010|MENGE=5000|MENEE=EA|VPREI=0|PEINH=1000|NETWR=62.50
E1EDP19|QUALF=001|IDTNR=M3-SCREW|KTEXT=M3 Screw
E1EDP26|QUALF=001|BETRG=12.50
E1EDS01|SUMID=011|SUMME=62.50";
    let SapIdoc::Invoic02(idoc_p) = SapIdoc::parse_auto(idoc_peinh).unwrap() else {
        panic!("expected INVOIC02");
    };
    let inv_p = idoc_p
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("E1EDP26(001) fallback divided by PEINH must reconcile");
    assert_eq!(inv_p.lines[0].unit_price, dec("0.0125"));
    assert_eq!(inv_p.lines[0].line_total, dec("62.50"));
    assert_eq!(inv_p.grand_total, dec("62.50"));
}

#[test]
fn regression_rt4_p10_p1_05_idoc_xml_nested_tags_cdata_spaces_and_duplicate_fields() {
    let base_xml = |ktext_inner: &str, extra_netwr: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1">
      <DOCNUM>0000000000920030</DOCNUM>
      <IDOCTYP>INVOIC02</IDOCTYP>
      <MESTYP>INVOIC</MESTYP>
      <SNDPRN>VEND</SNDPRN>
      <RCVPRN>US01</RCVPRN>
      <CREDAT>20260601</CREDAT>
      <CRETIM>120000</CRETIM>
    </EDI_DC40>
    <E1EDK01 SEGMENT="1">
      <CURCY>USD</CURCY>
      <BELNR>INV-XML-1</BELNR>
      <BSART>INVO</BSART>
    </E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>000010</POSEX>
      <MENGE>1</MENGE>
      <MENEE>EA</MENEE>
      <VPREI>100.00</VPREI>
      <NETWR>100.00</NETWR>
      {extra_netwr}
      <E1EDP19 SEGMENT="1">
        <QUALF>001</QUALF>
        <IDTNR>BOLT-M6</IDTNR>
        <KTEXT>{ktext_inner}</KTEXT>
      </E1EDP19>
    </E1EDP01>
    <E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>100.00</SUMME></E1EDS01>
  </IDOC>
</INVOIC02>"#
        )
    };

    // 1. Nested known segment tag inside open field MUST be rejected.
    assert!(matches!(
        Invoic02Idoc::parse_xml(&base_xml("Bolt<E1EDP04>123</E1EDP04>Nut", "")),
        Err(WireError::IdocParse(_))
    ));

    // 2. Nested empty tag inside open field MUST be rejected.
    assert!(matches!(
        Invoic02Idoc::parse_xml(&base_xml("A<NETWR/>B", "")),
        Err(WireError::IdocParse(_))
    ));

    // 3. CDATA surrounding whitespace MUST be preserved (not collapsed to "Bolt&Nut").
    let cdata_doc = Invoic02Idoc::parse_xml(&base_xml("  Bolt <![CDATA[&]]> Nut  ", ""))
        .expect("CDATA with spaces must parse cleanly");
    assert_eq!(cdata_doc.items[0].object_ids[0].ktext, "Bolt & Nut");

    // 4. Duplicate field in XML (<NETWR>100.00</NETWR><NETWR>99999</NETWR> or <NETWR/>) MUST fail.
    assert!(matches!(
        Invoic02Idoc::parse_xml(&base_xml("Bolt", "<NETWR>99999.00</NETWR>")),
        Err(WireError::IdocParse(_))
    ));
    assert!(matches!(
        Invoic02Idoc::parse_xml(&base_xml("Bolt", "<NETWR/>")),
        Err(WireError::IdocParse(_))
    ));

    // 5. Duplicate field in flat-file (NETWR=100|NETWR=99999) MUST fail.
    let dup_flat = "\
EDI_DC40|DOCNUM=0000000000920031|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-DUP-F|BSART=INVO
E1EDP01|POSEX=000010|MENGE=1|MENEE=EA|VPREI=100|NETWR=100|NETWR=99999
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Part
E1EDS01|SUMID=011|SUMME=100";
    assert!(matches!(
        Invoic02Idoc::parse_flat(dup_flat),
        Err(WireError::IdocParse(_))
    ));
}

#[test]
fn regression_rt4_p10_p1_06_invoic02_credit_memo_line_math_and_e1edp26_003_conflicts() {
    let co = CompanyCode::new("US01");

    // 1. CRME with forged NETWR=-999999.00 vs MENGE=10 * VPREI=100 MUST fail.
    let forged_crme = "\
EDI_DC40|DOCNUM=0000000000920040|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=CRME-FORGED|WKURS=1.00|BSART=CRME
E1EDK03|IDDAT=012|DATUM=20260601
E1EDP01|POSEX=1|MENGE=10|MENEE=EA|VPREI=100|NETWR=-999999.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDS01|SUMID=011|SUMME=-999999.00";
    let SapIdoc::Invoic02(doc_forged) = SapIdoc::parse_auto(forged_crme).unwrap() else {
        panic!("expected INVOIC02");
    };
    assert!(matches!(
        doc_forged.to_tax_invoice(co.clone()),
        Err(WireError::IdocParse(_))
    ));

    // 2. CRME with zero quantity and non-zero NETWR MUST fail.
    let zero_qty_crme = forged_crme
        .replace("MENGE=10", "MENGE=0")
        .replace("-999999.00", "-0.01");
    let SapIdoc::Invoic02(doc_zqty) = SapIdoc::parse_auto(&zero_qty_crme).unwrap() else {
        panic!("expected INVOIC02");
    };
    assert!(matches!(
        doc_zqty.to_tax_invoice(co.clone()),
        Err(WireError::IdocParse(_))
    ));

    // 3. Valid CRME with MENGE=10|VPREI=100|NETWR=-1000.00 succeeds.
    let ok_crme = forged_crme.replace("-999999.00", "-1000.00");
    let SapIdoc::Invoic02(doc_ok_crme) = SapIdoc::parse_auto(&ok_crme).unwrap() else {
        panic!("expected INVOIC02");
    };
    let inv_crme = doc_ok_crme.to_tax_invoice(co.clone()).unwrap();
    assert_eq!(inv_crme.kind, InvoiceKind::CreditNote);
    assert_eq!(inv_crme.grand_total, dec("-1000.00"));

    // 4. Conflicting E1EDP01.NETWR=9999 + E1EDP26(003)=1000 MUST fail.
    let conflict_p26 = "\
EDI_DC40|DOCNUM=0000000000920041|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-CONFLICT-003|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDP01|POSEX=1|MENGE=10|MENEE=EA|VPREI=100|NETWR=9999.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDP26|QUALF=003|BETRG=1000.00
E1EDS01|SUMID=011|SUMME=1000.00";
    let SapIdoc::Invoic02(doc_conf) = SapIdoc::parse_auto(conflict_p26).unwrap() else {
        panic!("expected INVOIC02");
    };
    assert!(matches!(
        doc_conf.to_tax_invoice(co.clone()),
        Err(WireError::IdocParse(_))
    ));

    // 5. Duplicate E1EDP26(003) segments MUST fail.
    let dup_p26 = "\
EDI_DC40|DOCNUM=0000000000920042|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-DUP-003|WKURS=1.00|BSART=INVO
E1EDK03|IDDAT=012|DATUM=20260601
E1EDP01|POSEX=1|MENGE=10|MENEE=EA|VPREI=100|NETWR=1000.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDP26|QUALF=003|BETRG=1000.00
E1EDP26|QUALF=003|BETRG=500.00
E1EDS01|SUMID=011|SUMME=1000.00";
    let SapIdoc::Invoic02(doc_dup) = SapIdoc::parse_auto(dup_p26).unwrap() else {
        panic!("expected INVOIC02");
    };
    assert!(matches!(
        doc_dup.to_tax_invoice(co),
        Err(WireError::IdocParse(_))
    ));
}

#[test]
fn regression_rt4_p10_p1_07_x12_dup_cur_810_line_header_pollution_and_same_ccy_fx() {
    let cfg = X12EnvelopeConfig::default();

    // 1. Duplicate header CUR segments rejected in 850, 855, and 810.
    let dup_cur_850 = X12Interchange::single_transaction(
        &cfg,
        "PO",
        "850",
        vec![
            bomcad_wire::X12Segment::new(
                "BEG",
                vec!["00".into(), "NE".into(), "PO-DUPCUR".into(), String::new(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "EUR".into(), "1.10".into()]),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "JPY".into()]),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "1".into(), "EA".into(), "100".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi850::parse(&dup_cur_850), Err(WireError::X12Parse(_))));

    let dup_cur_855 = X12Interchange::single_transaction(
        &cfg,
        "PR",
        "855",
        vec![
            bomcad_wire::X12Segment::new(
                "BAK",
                vec!["00".into(), "AC".into(), "PO-DUPCUR".into(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "EUR".into()]),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "JPY".into()]),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "1".into(), "EA".into(), "100".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi855::parse(&dup_cur_855), Err(WireError::X12Parse(_))));

    let dup_cur_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260601".into(), "INV-DUPCUR".into(), "20260525".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "EUR".into(), "1.10".into()]),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "JPY".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "1".into(), "EA".into(), "100".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["10000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi810::parse(&dup_cur_810), Err(WireError::X12Parse(_))));

    // 2. Line-level REF/N1/DTM inside IT1 do NOT pollute Edi810 header fields.
    let line_loop_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260601".into(), "INV-LOOP-1".into(), "20260525".into(), "PO-1".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
            bomcad_wire::X12Segment::new("REF", vec!["SE".into(), "HDR-SERIES".into()]),
            bomcad_wire::X12Segment::new("N1", vec!["SE".into(), "Real Vendor LLC".into(), "92".into(), "V-REAL".into()]),
            bomcad_wire::X12Segment::new("N1", vec!["BY".into(), "Real Buyer Inc".into(), "92".into(), "B-REAL".into()]),
            bomcad_wire::X12Segment::new("DTM", vec!["013".into(), "20260701".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "1".into(), "EA".into(), "100.00".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("REF", vec!["SE".into(), "SN-999".into()]),
            bomcad_wire::X12Segment::new("DTM", vec!["013".into(), "20990101".into()]),
            bomcad_wire::X12Segment::new("N1", vec!["SE".into(), "Line ShipFrom".into(), "92".into(), "V-FAKE".into()]),
            bomcad_wire::X12Segment::new("N3", vec!["999 Spoof St".into()]),
            bomcad_wire::X12Segment::new("N4", vec!["Spoofville".into(), "ZZ".into(), "00000".into(), "XX".into()]),
            bomcad_wire::X12Segment::new("TDS", vec!["10000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs_loop) = Edi810::parse(&line_loop_810).unwrap();
    let inv_loop = docs_loop[0].to_tax_invoice(CompanyCode::new("US01")).unwrap();
    assert_eq!(inv_loop.series, "HDR-SERIES");
    assert_eq!(inv_loop.due_date, d(2026, 7, 1));
    assert_eq!(inv_loop.seller.legal_name, "Real Vendor LLC");
    assert_eq!(inv_loop.buyer.legal_name, "Real Buyer Inc");
    assert!(inv_loop.buyer.street.is_empty());
    assert_eq!(docs_loop[0].parties.len(), 2);

    // 3. Same-currency non-1.0 FX rejected in 850 to_purchase_order and ORDERS05 to_purchase_order/to_sales_order.
    let store = InMemoryEventStore::new();
    let actor = Actor::system_admin("fx-guard");
    let po_defaults = PoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        vendor_id: VendorId::new("V-1"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
    };
    let so_defaults = SoImportDefaults {
        company: CompanyCode::new("US01"),
        plant: PlantId::new("US-01"),
        customer_id: CustomerId::new("C-1"),
        functional_currency: Currency::USD,
        fx_rate_to_functional: Decimal::ONE,
    };

    let bad_850_fx = X12Interchange::single_transaction(
        &cfg,
        "PO",
        "850",
        vec![
            bomcad_wire::X12Segment::new(
                "BEG",
                vec!["00".into(), "NE".into(), "PO-SAMEFX".into(), String::new(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["BY".into(), "USD".into(), "1.15".into()]),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "2".into(), "EA".into(), "50.00".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs_850_fx) = Edi850::parse(&bad_850_fx).unwrap();
    assert!(matches!(
        docs_850_fx[0].to_purchase_order(&po_defaults, &actor, &store, "wire-test"),
        Err(WireError::X12Parse(_))
    ));

    let bad_orders05_fx = "\
EDI_DC40|DOCNUM=0000000000920050|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=A|RCVPRN=B|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=ORD-SAMEFX|WKURS=1.15|BSART=NB
E1EDKA1|PARVW=LF|PARTN=V-1|NAME1=Vendor
E1EDP01|POSEX=000010|MENGE=2|MENEE=EA|VPREI=50.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Part";
    let SapIdoc::Orders05(o_fx) = SapIdoc::parse_auto(bad_orders05_fx).unwrap() else {
        panic!("expected ORDERS05");
    };
    assert!(matches!(
        o_fx.to_purchase_order(&po_defaults, &actor, &store, "wire-test"),
        Err(WireError::IdocParse(_))
    ));
    assert!(matches!(
        o_fx.to_sales_order(&so_defaults, &actor, &store, "wire-test"),
        Err(WireError::IdocParse(_))
    ));
}

#[test]
fn regression_rt4_p10_p1_08_statutory_zero_rate_vat_categories_roundtrip() {
    let issue_dt = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
    let cfg = X12EnvelopeConfig::default();

    let mixed_eu = TaxInvoice {
        invoice_id: "INV-EU-CATS".into(),
        company: CompanyCode::new("DE01"),
        series: "RE".into(),
        folio: "2026-88".into(),
        kind: InvoiceKind::Standard,
        issue_datetime: issue_dt,
        due_date: d(2026, 7, 1),
        currency: Currency::EUR,
        fx_rate_to_functional: Decimal::ONE,
        seller: sample_party("Munich Precision GmbH", "DE123456789", "DE", "Munich", "BY"),
        buyer: sample_party("Paris Robotics SAS", "FR987654321", "FR", "Paris", "IDF"),
        payment_terms: "NET30".into(),
        payment_method: "EDI810".into(),
        payment_form: "30".into(),
        buyer_reference: Some("PO-EU-88".into()),
        export_code: None,
        lines: vec![
            TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::new("EXEMPT-SVC"),
                description: "Exempt line".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: dec("100.00"),
                commodity_code: None,
                tax_category: "E".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 2,
                part_id: PartId::new("RC-SVC"),
                description: "Reverse charge line".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("200.00"),
                line_total: dec("200.00"),
                commodity_code: None,
                tax_category: "AE".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 3,
                part_id: PartId::new("IC-GOODS"),
                description: "Intra-EU supply".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("150.00"),
                line_total: dec("150.00"),
                commodity_code: None,
                tax_category: "K".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 4,
                part_id: PartId::new("EXPORT-GOODS"),
                description: "Export outside EU".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("50.00"),
                line_total: dec("50.00"),
                commodity_code: None,
                tax_category: "G".into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
            TaxInvoiceLine {
                line_no: 5,
                part_id: PartId::new("STD-PART"),
                description: "Standard 19% VAT".into(),
                quantity: dec("1"),
                unit: Unit::Ea,
                unit_price: dec("100.00"),
                line_total: dec("100.00"),
                commodity_code: None,
                tax_category: "S".into(),
                tax_rate: dec("0.19"),
                tax_amount: dec("19.00"),
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            },
        ],
        subtotal: dec("600.00"),
        tax_total: dec("19.00"),
        withholding_total: Decimal::ZERO,
        grand_total: dec("619.00"),
        reference_po: Some("PO-EU-88".into()),
        reference_so: None,
        wbs_id: None,
        partner_company: None,
    };

    // 1. X12 810 round-trip preserves E/AE/K/G on lines while keeping summary_taxes limited to S 19%.
    let edi = Edi810::from_tax_invoice(&mixed_eu, None);
    assert_eq!(edi.summary_taxes.len(), 1);
    assert_eq!(edi.summary_taxes[0].tax_category.as_deref(), Some("S"));
    let wire = edi.serialize(&cfg).unwrap();
    let (_, parsed_810) = Edi810::parse(&wire).unwrap();
    let rt_810 = parsed_810[0].to_tax_invoice(CompanyCode::new("DE01")).unwrap();
    let cats_810: Vec<&str> = rt_810.lines.iter().map(|l| l.tax_category.as_str()).collect();
    assert_eq!(cats_810, vec!["E", "AE", "K", "G", "S"]);

    // 2. SAP INVOIC02 XML + flat round-trip preserves E/AE/K/G on lines while keeping header E1EDK04 limited to S 19%.
    let idoc = Invoic02Idoc::from_tax_invoice(
        &mixed_eu,
        EdiDc40::new("920060", "INVOIC02", "INVOIC", d(2026, 6, 1)),
    );
    assert_eq!(idoc.taxes.len(), 1);
    assert_eq!(idoc.taxes[0].mwskz, "S");
    let xml = idoc.to_xml().unwrap();
    let rt_idoc = Invoic02Idoc::parse_xml(&xml)
        .unwrap()
        .to_tax_invoice(CompanyCode::new("DE01"))
        .unwrap();
    let cats_idoc: Vec<&str> = rt_idoc.lines.iter().map(|l| l.tax_category.as_str()).collect();
    assert_eq!(cats_idoc, vec!["E", "AE", "K", "G", "S"]);

    // 3. Pure Reverse Charge (tax_total=0, all lines AE) also preserves AE across both formats.
    let mut pure_rc = mixed_eu;
    pure_rc.lines = vec![pure_rc.lines[1].clone()];
    pure_rc.lines[0].line_no = 1;
    pure_rc.subtotal = dec("200.00");
    pure_rc.tax_total = Decimal::ZERO;
    pure_rc.grand_total = dec("200.00");

    let rc_wire = Edi810::from_tax_invoice(&pure_rc, None).serialize(&cfg).unwrap();
    let rc_810 = Edi810::parse(&rc_wire).unwrap().1[0]
        .to_tax_invoice(CompanyCode::new("DE01"))
        .unwrap();
    assert_eq!(rc_810.lines[0].tax_category, "AE");

    let rc_idoc_xml = Invoic02Idoc::from_tax_invoice(
        &pure_rc,
        EdiDc40::new("920061", "INVOIC02", "INVOIC", d(2026, 6, 1)),
    )
    .to_xml()
    .unwrap();
    let rc_idoc = Invoic02Idoc::parse_xml(&rc_idoc_xml)
        .unwrap()
        .to_tax_invoice(CompanyCode::new("DE01"))
        .unwrap();
    assert_eq!(rc_idoc.lines[0].tax_category, "AE");
}

#[test]
fn regression_rt4_p10_p1_09_subtotal_zero_foc_810_negative_orders_and_sac_e1edk05() {
    let cfg = X12EnvelopeConfig::default();

    // 1. Standard X12 810 accepts $0.00 FOC line (matching INVOIC02 and enabling round-trip).
    let foc_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260601".into(), "INV-FOC-810".into(), "20260525".into(), "PO-FOC".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "1".into(), "EA".into(), "0.00".into(), "PE".into(), "BP".into(), "WARRANTY-PART".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["0".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, foc_docs) = Edi810::parse(&foc_810).expect("$0.00 FOC 810 must parse");
    let foc_inv = foc_docs[0]
        .to_tax_invoice(CompanyCode::new("US01"))
        .expect("$0.00 FOC 810 must convert to TaxInvoice");
    assert_eq!(foc_inv.subtotal, Decimal::ZERO);
    assert_eq!(foc_inv.grand_total, Decimal::ZERO);

    // 2. subtotal==0 with summary-only tax:
    //    2a. Single $0 FOC customs VAT-only line allocates explicitly onto line 0 (balanced).
    let customs_vat_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260601".into(), "INV-CUSTOMS-1".into(), "20260525".into(), "PO-FOC".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "EUR".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "1".into(), "EA".into(), "0.00".into(), "PE".into(), "BP".into(), "SAMPLE".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["1900".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "19.00".into(), "19".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let inv_customs = Edi810::parse(&customs_vat_810).unwrap().1[0]
        .to_tax_invoice(CompanyCode::new("DE01"))
        .unwrap();
    assert_eq!(inv_customs.tax_total, dec("19.00"));
    assert_eq!(inv_customs.lines[0].tax_amount, dec("19.00"));
    assert_eq!(
        inv_customs.subtotal + inv_customs.tax_total - inv_customs.withholding_total,
        inv_customs.grand_total
    );

    //    2b. Multi-line subtotal==0 (offsetting credit lines +100 / -100) with summary-only tax/wh fails closed.
    let offsetting_810 = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260601".into(), "CN-OFFSET-1".into(), "20260525".into(), "PO-1".into(), String::new(), String::new(), "CR".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "1".into(), "EA".into(), "100.00".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["2".into(), "-1".into(), "EA".into(), "100.00".into(), "PE".into(), "BP".into(), "P2".into()],
            ),
            bomcad_wire::X12Segment::new("TDS", vec!["1000".into()]),
            bomcad_wire::X12Segment::new("TXI", vec!["VA".into(), "10.00".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(
        Edi810::parse(&offsetting_810).unwrap().1[0].to_tax_invoice(CompanyCode::new("US01")),
        Err(WireError::X12Parse(_))
    ));

    let offsetting_idoc = "\
EDI_DC40|DOCNUM=0000000000920070|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=CRME-OFF|WKURS=1.00|BSART=CRME
E1EDK03|IDDAT=012|DATUM=20260601
E1EDK04|MWSKZ=S|MSATZ=10|MWSBT=10.00
E1EDP01|POSEX=1|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item 1
E1EDP01|POSEX=2|MENGE=-1|MENEE=EA|VPREI=100.00|NETWR=-100.00
E1EDP19|QUALF=001|IDTNR=P2|KTEXT=Item 2
E1EDS01|SUMID=011|SUMME=10.00";
    let SapIdoc::Invoic02(off_idoc_doc) = SapIdoc::parse_auto(offsetting_idoc).unwrap() else {
        panic!("expected INVOIC02");
    };
    assert!(matches!(
        off_idoc_doc.to_tax_invoice(CompanyCode::new("US01")),
        Err(WireError::IdocParse(_))
    ));

    // 3. Negative qty/price/weight rejected in 850, 855, and 856 parsers.
    let neg_850_qty = X12Interchange::single_transaction(
        &cfg,
        "PO",
        "850",
        vec![
            bomcad_wire::X12Segment::new(
                "BEG",
                vec!["00".into(), "NE".into(), "PO-NEG-Q".into(), String::new(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "-5".into(), "EA".into(), "10.00".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi850::parse(&neg_850_qty), Err(WireError::X12Parse(_))));

    let neg_850_price = neg_850_qty.replace("*-5*", "*5*").replace("*10.00*", "*-10.00*");
    assert!(matches!(Edi850::parse(&neg_850_price), Err(WireError::X12Parse(_))));

    let neg_855_ack = X12Interchange::single_transaction(
        &cfg,
        "PR",
        "855",
        vec![
            bomcad_wire::X12Segment::new(
                "BAK",
                vec!["00".into(), "AC".into(), "PO-NEG-855".into(), "20260601".into()],
            ),
            bomcad_wire::X12Segment::new(
                "PO1",
                vec!["1".into(), "5".into(), "EA".into(), "10.00".into(), "PE".into(), "BP".into(), "P1".into()],
            ),
            bomcad_wire::X12Segment::new("ACK", vec!["IA".into(), "-5".into(), "EA".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi855::parse(&neg_855_ack), Err(WireError::X12Parse(_))));

    let neg_855_price = neg_855_ack.replace("*10.00*", "*-10.00*").replace("*-5*", "*5*");
    assert!(matches!(Edi855::parse(&neg_855_price), Err(WireError::X12Parse(_))));

    let neg_856_wt = X12Interchange::single_transaction(
        &cfg,
        "SH",
        "856",
        vec![
            bomcad_wire::X12Segment::new("BSN", vec!["00".into(), "ASN-NEG-1".into(), "20260601".into(), "1200".into()]),
            bomcad_wire::X12Segment::new("HL", vec!["1".into(), String::new(), "S".into(), "1".into()]),
            bomcad_wire::X12Segment::new("TD1", vec!["CTN25".into(), "1".into(), String::new(), String::new(), String::new(), "G".into(), "-12.5".into(), "KG".into()]),
            bomcad_wire::X12Segment::new("HL", vec!["2".into(), "1".into(), "O".into(), "1".into()]),
            bomcad_wire::X12Segment::new("PRF", vec!["PO-1".into()]),
            bomcad_wire::X12Segment::new("HL", vec!["3".into(), "2".into(), "I".into(), "0".into()]),
            bomcad_wire::X12Segment::new("LIN", vec!["1".into(), "BP".into(), "P1".into()]),
            bomcad_wire::X12Segment::new("SN1", vec!["1".into(), "5".into(), "EA".into()]),
        ],
    )
    .serialize()
    .unwrap();
    assert!(matches!(Edi856::parse(&neg_856_wt), Err(WireError::X12Parse(_))));

    let neg_856_qty = neg_856_wt.replace("*-12.5*", "*12.5*").replace("SN1*1*5*EA", "SN1*1*-5*EA");
    assert!(matches!(Edi856::parse(&neg_856_qty), Err(WireError::X12Parse(_))));

    // 4. Non-zero SAC (810) and E1EDK05/E1EDP05 (INVOIC02) fail closed; zero/informational ones pass.
    let sac_810 = |sac_elems: Vec<String>| {
        X12Interchange::single_transaction(
            &cfg,
            "IN",
            "810",
            vec![
                bomcad_wire::X12Segment::new(
                    "BIG",
                    vec!["20260601".into(), "INV-SAC-1".into(), "20260525".into(), "PO-1".into()],
                ),
                bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec!["1".into(), "1".into(), "EA".into(), "100.00".into(), "PE".into(), "BP".into(), "P1".into()],
                ),
                bomcad_wire::X12Segment::new("TDS", vec!["10000".into()]),
                bomcad_wire::X12Segment::new("SAC", sac_elems),
            ],
        )
        .serialize()
        .unwrap()
    };
    assert!(matches!(
        Edi810::parse(&sac_810(vec!["C".into(), "D240".into(), String::new(), String::new(), "5000".into()])),
        Err(WireError::X12Parse(_))
    ));
    assert!(matches!(
        Edi810::parse(&sac_810(vec!["A".into(), "C310".into(), String::new(), String::new(), String::new(), "3".into(), "10".into()])),
        Err(WireError::X12Parse(_))
    ));
    Edi810::parse(&sac_810(vec!["N".into(), "D240".into(), String::new(), String::new(), "0".into()]))
        .expect("zero informational SAC must still parse");

    let e1edk05_flat = "\
EDI_DC40|DOCNUM=0000000000920071|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-K05|BSART=INVO
E1EDK05|ALCKZ=+|KSCHL=ZF00|BETRG=50.00
E1EDP01|POSEX=1|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDS01|SUMID=011|SUMME=100.00";
    assert!(matches!(
        Invoic02Idoc::parse_flat(e1edk05_flat),
        Err(WireError::IdocParse(_))
    ));

    let e1edp05_flat = "\
EDI_DC40|DOCNUM=0000000000920072|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-P05|BSART=INVO
E1EDP01|POSEX=1|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP05|ALCKZ=-|KSCHL=RB00|BETRG=25.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDS01|SUMID=011|SUMME=100.00";
    assert!(matches!(
        Invoic02Idoc::parse_flat(e1edp05_flat),
        Err(WireError::IdocParse(_))
    ));

    let e1edk05_zero = e1edk05_flat.replace("BETRG=50.00", "BETRG=0.00");
    Invoic02Idoc::parse_flat(&e1edk05_zero).expect("zero informational E1EDK05 must pass");

    let e1edp05_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1"><DOCNUM>0000000000920073</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP><SNDPRN>V</SNDPRN><RCVPRN>US01</RCVPRN><CREDAT>20260601</CREDAT><CRETIM>120000</CRETIM></EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>USD</CURCY><BELNR>INV-P05-XML</BELNR><BSART>INVO</BSART></E1EDK01>
    <E1EDP01 SEGMENT="1">
      <POSEX>1</POSEX><MENGE>1</MENGE><MENEE>EA</MENEE><VPREI>100.00</VPREI><NETWR>100.00</NETWR>
      <E1EDP05><ALCKZ>-</ALCKZ><KSCHL>K007</KSCHL><KPERC>10</KPERC></E1EDP05>
      <E1EDP19 SEGMENT="1"><QUALF>001</QUALF><IDTNR>P1</IDTNR><KTEXT>Item</KTEXT></E1EDP19>
    </E1EDP01>
    <E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>100.00</SUMME></E1EDS01>
  </IDOC>
</INVOIC02>"#;
    assert!(matches!(
        Invoic02Idoc::parse_xml(e1edp05_xml),
        Err(WireError::IdocParse(_))
    ));
}

#[test]
fn rt4_p3_p0_02_x12_big07_and_idoc_bsart_action_allowlist() {
    let cfg = X12EnvelopeConfig::default();

    let build_810 = |big07: &str| {
        X12Interchange::single_transaction(
            &cfg,
            "IN",
            "810",
            vec![
                bomcad_wire::X12Segment::new(
                    "BIG",
                    vec![
                        "20260601".into(),
                        "INV-BIG07".into(),
                        "20260525".into(),
                        "PO-1".into(),
                        String::new(),
                        String::new(),
                        big07.into(),
                    ],
                ),
                bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
                bomcad_wire::X12Segment::new(
                    "IT1",
                    vec![
                        "1".into(),
                        "2".into(),
                        "EA".into(),
                        "50.00".into(),
                        "PE".into(),
                        "BP".into(),
                        "P1".into(),
                    ],
                ),
                bomcad_wire::X12Segment::new("TDS", vec!["10000".into()]),
            ],
        )
        .serialize()
        .unwrap()
    };

    // 1. X12 810 BIG07 credit notes: CR, CN, CM (trimmed, case-insensitive)
    for code in ["CR", "CN", "CM", " cm ", "cr"] {
        let (_, docs) = Edi810::parse(&build_810(code)).expect("credit note BIG07 parses");
        let inv = docs[0].to_tax_invoice(CompanyCode::new("US01")).unwrap();
        assert_eq!(inv.kind, InvoiceKind::CreditNote, "BIG07='{code}'");
    }

    // 2. X12 810 BIG07 standard invoices: empty, DI, IN
    for code in ["", "DI", "IN", " in "] {
        let (_, docs) = Edi810::parse(&build_810(code)).expect("standard BIG07 parses");
        let inv = docs[0].to_tax_invoice(CompanyCode::new("US01")).unwrap();
        assert_eq!(inv.kind, InvoiceKind::Standard, "BIG07='{code}'");
    }

    // 3. Unsupported X12 810 BIG07 codes MUST be rejected on parse AND on to_tax_invoice
    for bad in ["PR", "ME", "CO", "DR", "XX"] {
        assert!(
            matches!(Edi810::parse(&build_810(bad)), Err(WireError::X12Parse(_))),
            "unsupported BIG07='{bad}' must fail on parse"
        );
    }
    let (_, mut docs) = Edi810::parse(&build_810("DI")).unwrap();
    docs[0].transaction_type = "PR".to_string();
    assert!(matches!(
        docs[0].to_tax_invoice(CompanyCode::new("US01")),
        Err(WireError::X12Parse(_))
    ));

    // 4. SAP IDoc INVOIC02 ACTION=003 (cancel/delete) MUST be rejected
    let cancel_flat = "\
EDI_DC40|DOCNUM=0000000000930001|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|ACTION=003|CURCY=USD|BELNR=INV-CANCEL|BSART=INVO
E1EDP01|POSEX=1|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDS01|SUMID=011|SUMME=100.00";
    let cancel_doc = Invoic02Idoc::parse_flat(cancel_flat).unwrap();
    assert!(matches!(
        cancel_doc.to_tax_invoice(CompanyCode::new("US01")),
        Err(WireError::IdocParse(_))
    ));

    // 5. SAP IDoc INVOIC02 BSART credit memos & standard allowlist & rejections
    let build_invoic_bsart = |bsart_field: &str| {
        format!(
            "\
EDI_DC40|DOCNUM=0000000000930002|IDOCTYP=INVOIC02|MESTYP=INVOIC|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=INV-BSART{bsart_field}
E1EDP01|POSEX=1|MENGE=1|MENEE=EA|VPREI=100.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item
E1EDS01|SUMID=011|SUMME=100.00"
        )
    };

    for code in ["CRME", "G2", "GS", "RE", "CR", "CN", "CM", " g2 "] {
        let doc = Invoic02Idoc::parse_flat(&build_invoic_bsart(&format!("|BSART={code}"))).unwrap();
        let inv = doc.to_tax_invoice(CompanyCode::new("US01")).unwrap();
        assert_eq!(inv.kind, InvoiceKind::CreditNote, "BSART='{code}'");
    }
    for bsart_field in ["", "|BSART=", "|BSART=INVO", "|BSART=F2", "|BSART=IV"] {
        let doc = Invoic02Idoc::parse_flat(&build_invoic_bsart(bsart_field)).unwrap();
        let inv = doc.to_tax_invoice(CompanyCode::new("US01")).unwrap();
        assert_eq!(inv.kind, InvoiceKind::Standard, "bsart_field='{bsart_field}'");
    }
    for bad in ["S1", "S2", "F5", "F8", "NB", "OR"] {
        let doc = Invoic02Idoc::parse_flat(&build_invoic_bsart(&format!("|BSART={bad}"))).unwrap();
        assert!(
            matches!(
                doc.to_tax_invoice(CompanyCode::new("US01")),
                Err(WireError::IdocParse(_))
            ),
            "unsupported INVOIC02 BSART='{bad}' must be rejected"
        );
    }

    // 6. Omitted BSART on ORDERS05 still defaults to "NB"
    let orders_no_bsart = "\
EDI_DC40|DOCNUM=0000000000930003|IDOCTYP=ORDERS05|MESTYP=ORDERS|SNDPRN=V|RCVPRN=US01|CREDAT=20260601|CRETIM=120000
E1EDK01|CURCY=USD|BELNR=PO-DEF-BSART
E1EDP01|POSEX=1|MENGE=2|MENEE=EA|VPREI=50.00|NETWR=100.00
E1EDP19|QUALF=001|IDTNR=P1|KTEXT=Item";
    let orders_doc = Orders05Idoc::parse_flat(orders_no_bsart).unwrap();
    assert_eq!(orders_doc.header.bsart, "NB");
}

#[test]
fn rt4_p3_p0_04_idoc_rejects_nested_segment_smuggling_and_e1eds01_sunit_mismatch() {
    let base_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<INVOIC02>
  <IDOC BEGIN="1">
    <EDI_DC40 SEGMENT="1"><DOCNUM>0000000000930010</DOCNUM><IDOCTYP>INVOIC02</IDOCTYP><MESTYP>INVOIC</MESTYP><SNDPRN>V</SNDPRN><RCVPRN>DE01</RCVPRN><CREDAT>20260601</CREDAT><CRETIM>120000</CRETIM></EDI_DC40>
    <E1EDK01 SEGMENT="1"><CURCY>EUR</CURCY><BELNR>INV-SMUGGLE</BELNR><BSART>INVO</BSART></E1EDK01>
    <E1EDK02 SEGMENT="1"><QUALF>001</QUALF><BELNR>PO-1</BELNR></E1EDK02>
    <E1EDK03 SEGMENT="1"><IDDAT>012</IDDAT><DATUM>20260601</DATUM></E1EDK03>
    <E1EDK04 SEGMENT="1"><MWSKZ>S</MWSKZ><MSATZ>0</MSATZ><MWSBT>0</MWSBT></E1EDK04>
    <E1EDKA1 SEGMENT="1"><PARVW>RS</PARVW><PARTN>DE123</PARTN><NAME1>Supplier</NAME1></E1EDKA1>
    <E1EDP01 SEGMENT="1">
      <POSEX>1</POSEX><MENGE>1</MENGE><MENEE>EA</MENEE><VPREI>100.00</VPREI><NETWR>100.00</NETWR>
      <E1EDP19 SEGMENT="1"><QUALF>001</QUALF><IDTNR>P1</IDTNR><KTEXT>Item</KTEXT></E1EDP19>
    </E1EDP01>
    <E1EDS01 SEGMENT="1"><SUMID>001</SUMID><SUMME>1</SUMME><SUNIT>EA</SUNIT></E1EDS01>
    <E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>100.00</SUMME><SUNIT>EUR</SUNIT></E1EDS01>
  </IDOC>
</INVOIC02>"#;

    // Baseline valid XML parses and converts cleanly (SUMID=001 SUNIT=EA is non-monetary count).
    let ok_doc = Invoic02Idoc::parse_xml(base_xml).expect("valid baseline XML parses");
    ok_doc
        .to_tax_invoice(CompanyCode::new("DE01"))
        .expect("matching EUR SUNIT passes");

    // 1. Nested E1EDK05/E1EDP05/E1EDS01 smuggling inside every header/summary/leaf segment MUST fail!
    let smuggled_k05 = r#"<E1EDK05 SEGMENT="1"><ALCKZ>+</ALCKZ><KSCHL>ZF00</KSCHL><BETRG>50.00</BETRG></E1EDK05>"#;
    for closing_tag in [
        "</E1EDK01>",
        "</E1EDK02>",
        "</E1EDK03>",
        "</E1EDK04>",
        "</E1EDKA1>",
        "</E1EDP19>",
        "</E1EDS01>",
    ] {
        let tampered = base_xml.replacen(closing_tag, &format!("{smuggled_k05}{closing_tag}"), 1);
        assert!(
            matches!(Invoic02Idoc::parse_xml(&tampered), Err(WireError::IdocParse(_))),
            "smuggled E1EDK05 inside {closing_tag} must be rejected"
        );
    }

    let smuggled_s01 = r#"<E1EDS01 SEGMENT="1"><SUMID>011</SUMID><SUMME>999.00</SUMME></E1EDS01>"#;
    let tampered_s01 = base_xml.replacen("</E1EDK01>", &format!("{smuggled_s01}</E1EDK01>"), 1);
    assert!(matches!(
        Invoic02Idoc::parse_xml(&tampered_s01),
        Err(WireError::IdocParse(_))
    ));

    let smuggled_k05_in_p01 = base_xml.replacen("</E1EDP01>", &format!("{smuggled_k05}</E1EDP01>"), 1);
    assert!(matches!(
        Invoic02Idoc::parse_xml(&smuggled_k05_in_p01),
        Err(WireError::IdocParse(_))
    ));

    // 2. Monetary E1EDS01 SUNIT mismatch or invalid currency MUST fail!
    let bad_sunit_usd = base_xml.replace(
        "<SUMID>011</SUMID><SUMME>100.00</SUMME><SUNIT>EUR</SUNIT>",
        "<SUMID>011</SUMID><SUMME>100.00</SUMME><SUNIT>USD</SUNIT>",
    );
    let doc_usd = Invoic02Idoc::parse_xml(&bad_sunit_usd).unwrap();
    assert!(matches!(
        doc_usd.to_tax_invoice(CompanyCode::new("DE01")),
        Err(WireError::IdocParse(_))
    ));

    let bad_sunit_invalid = base_xml.replace(
        "<SUMID>011</SUMID><SUMME>100.00</SUMME><SUNIT>EUR</SUNIT>",
        "<SUMID>011</SUMID><SUMME>100.00</SUMME><SUNIT>INVALID</SUNIT>",
    );
    let doc_invalid = Invoic02Idoc::parse_xml(&bad_sunit_invalid).unwrap();
    assert!(doc_invalid.to_tax_invoice(CompanyCode::new("DE01")).is_err());
}

#[test]
fn rt4_p3_p1_05_x12_810_txi_wt_case_and_whitespace_normalization() {
    let cfg = X12EnvelopeConfig::default();

    // 1. Lowercase/whitespace TXI* wt *50.00*5~ at line level is normalized to "WT" and counted as withholding
    let raw_line_wt = X12Interchange::single_transaction(
        &cfg,
        "IN",
        "810",
        vec![
            bomcad_wire::X12Segment::new(
                "BIG",
                vec!["20260601".into(), "INV-WT-CASE-1".into(), "20260525".into(), "PO-WT".into(), String::new(), String::new(), "DI".into()],
            ),
            bomcad_wire::X12Segment::new("CUR", vec!["SE".into(), "USD".into()]),
            bomcad_wire::X12Segment::new(
                "IT1",
                vec!["1".into(), "10".into(), "EA".into(), "100.00".into(), "PE".into(), "BP".into(), "PART-1".into()],
            ),
            bomcad_wire::X12Segment::new("TXI", vec![" wt ".into(), "50.00".into(), "5".into()]),
            bomcad_wire::X12Segment::new("TDS", vec!["95000".into()]),
        ],
    )
    .serialize()
    .unwrap();
    let (_, docs) = Edi810::parse(&raw_line_wt).unwrap();
    assert_eq!(docs[0].lines[0].taxes[0].tax_type, "WT");
    let inv = docs[0].to_tax_invoice(CompanyCode::new("US01")).unwrap();
    assert_eq!(inv.withholding_total, dec("50.00"));
    assert_eq!(inv.tax_total, Decimal::ZERO);
    assert_eq!(inv.grand_total, dec("950.00"));

    // 2. Direct Edi810 struct with unnormalized summary TXI " wT " still classifies as withholding
    let mut manual = docs[0].clone();
    manual.lines[0].taxes.clear();
    manual.summary_taxes = vec![bomcad_wire::X12TaxInfo {
        tax_type: " wT ".to_string(),
        amount: dec("50.00"),
        percent: Some(dec("5")),
        tax_category: None,
    }];
    let inv2 = manual.to_tax_invoice(CompanyCode::new("US01")).unwrap();
    assert_eq!(inv2.withholding_total, dec("50.00"));
    assert_eq!(inv2.tax_total, Decimal::ZERO);
    assert_eq!(inv2.grand_total, dec("950.00"));
}



