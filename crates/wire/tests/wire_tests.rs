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
    X12Reference, odata_router, tax_invoice_to_vendor_invoice,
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
        VendorId::new("VEND-SIEMENS"),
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
            value: "VEND-SIEMENS".to_string(),
            description: None,
        }],
        parties: vec![X12Party {
            role: "SE".to_string(),
            name: "Siemens Power Electronics".to_string(),
            id_qualifier: Some("92".to_string()),
            id_code: Some("VEND-SIEMENS".to_string()),
            street: None,
            street2: None,
            city: Some("Munich".to_string()),
            state: None,
            postal_code: Some("80333".to_string()),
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
                    name: "Siemens Power Hub".to_string(),
                    id_qualifier: Some("92".to_string()),
                    id_code: Some("WH-DE-02".to_string()),
                    street: Some("Werner-von-Siemens-Str 1".to_string()),
                    street2: None,
                    city: Some("Munich".to_string()),
                    state: Some("BY".to_string()),
                    postal_code: Some("80333".to_string()),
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
        buyer: sample_party("EuroDrive AG", "DE987654321", "DE", "Stuttgart", "BW"),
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
