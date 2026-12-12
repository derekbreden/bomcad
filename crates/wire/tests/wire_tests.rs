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

