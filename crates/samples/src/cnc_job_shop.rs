use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances,
};
use bomcad_erp_core::{
    AccountCode, Actor, BinId, BusinessCalendar, CompanyCode, Currency, CustomerId, EventEnvelope,
    EventStore, LotId, PartId, PlantId, Qty, Revision, StorageLocation, Unit, VendorId,
};
use bomcad_ledger::{CrossSection, ReceiveBarRequest, RemnantService};
use bomcad_master::{
    AbcClass, BomLineRecord, BomRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord,
    MasterStore, PlantRecord, PostalAddress, RoutingOpRecord, RoutingRecord, UomConversion,
    VendorRecord, WarehouseBinRecord, WorkCenterRecord, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_ops::{
    CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation, WorkCenter,
    WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::TenantDb;
use bomcad_quality::{
    Characteristic, CharacteristicKind, GaugeRecord, InspectionPlan, InspectionPlanId,
    InspectionStage, QualityEngine,
};
use chrono::{Duration as ChronoDuration, NaiveDate};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::helpers::{
    SeededTenantFile, build_procedural_mesh_bytes, dec, open_books_workspace,
    persist_sample_mesh_file, recent_ytd_date,
};
use crate::{SAMPLE_SEEDER_WRITER, SampleResult};

pub(crate) fn seed_cnc_job_shop_workspace(
    tenant_dir: &Path,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let plant = PlantId::new("RP-01");
    let open_date = recent_ytd_date(today, 12);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = build_procedural_mesh_bytes("cnc_job_shop")?;
    let cad_file = persist_sample_mesh_file(
        tenant_dir,
        slug,
        db,
        company,
        &actor.id,
        "rp-manifold-01.mesh",
        &mesh_bytes,
        Some("item"),
        Some("RP-MANIFOLD-01"),
    )?;

    let plant_rec = PlantRecord {
        plant_id: plant.clone(),
        company: company.clone(),
        name: "Waukesha CNC Machining Shop".to_string(),
        address: PostalAddress {
            street: "2210 Pewaukee Machine Way".to_string(),
            street2: None,
            city: "Waukesha".to_string(),
            state: "WI".to_string(),
            postal_code: "53188".to_string(),
            country_iso2: "US".to_string(),
        },
        country_iso2: "US".to_string(),
        timezone: "America/Chicago".to_string(),
        calendar_code: "STD".to_string(),
    };
    let bin_rec = WarehouseBinRecord {
        id: "BIN-RP-RACKB1".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        sloc: StorageLocation::new("WH-MAIN"),
        zone: "BAR-STOCK".to_string(),
        bin_code: BinId::new("RACK-B1"),
        barcode: Some("RP-RACKB1".to_string()),
        max_weight_kg: Some(dec("1800")),
        abc_class: Some(AbcClass::A),
        active: true,
    };
    let customer = CustomerRecord {
        id: CustomerId::new("C-AERO"),
        company: company.clone(),
        code: "C-AERO".to_string(),
        name: "Apex Fluid Power Systems".to_string(),
        email: Some("purchasing@apexfluid.example".to_string()),
        phone: Some("262-555-0155".to_string()),
        sms_opt_in: false,
        billing_address: Some(PostalAddress {
            street: "N58 W6181 Columbia Rd".to_string(),
            street2: None,
            city: "Cedarburg".to_string(),
            state: "WI".to_string(),
            postal_code: "53012".to_string(),
            country_iso2: "US".to_string(),
        }),
        shipping_address: None,
        payment_terms_days: 30,
        credit_limit: Some(dec("50000")),
        tax_exempt: true,
        exemption_cert_no: Some("WI-MFG-2026-991".to_string()),
        saved_payment_ref: None,
        properties: Vec::new(),
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };
    let vendor = VendorRecord {
        id: VendorId::new("V-METALS"),
        company: company.clone(),
        code: "V-METALS".to_string(),
        name: "Midwest Alloy Bar & Plate".to_string(),
        email: Some("certs@midwestalloy.example".to_string()),
        phone: Some("414-555-0129".to_string()),
        address: None,
        currency: Currency::USD,
        payment_terms_days: 30,
        tax_id_tin: None,
        legal_entity_type: None,
        track_1099: false,
        form_1099_type: Form1099Type::None,
        default_expense_account: Some(AccountCode::new("1300")),
        is_subcontractor: false,
        intercompany_partner: None,
    };

    let items = vec![
        ItemRecord {
            id: PartId::new("BAR-6061-2IN"),
            company: company.clone(),
            sku: "BAR-6061-2IN".to_string(),
            name: "6061-T6 Aluminum Round Bar 2.00\" Dia".to_string(),
            description: "ASTM B211 6061-T6 extruded round bar stock, DFARS domestic melt"
                .to_string(),
            kind: ItemKind::RawBarStock,
            base_unit: Unit::In,
            uom_conversions: vec![UomConversion {
                from_unit: "BAR".to_string(),
                to_unit: "IN".to_string(),
                factor: dec("144"),
                alloy: Some("6061-T6".to_string()),
                density_lb_per_in3: Some(dec("0.0975")),
                cross_section_in2: Some(dec("3.1416")),
                saw_kerf_in: Some(dec("0.125")),
            }],
            standard_unit_cost_6dp: dec("1.333333"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("BAR-174PH-15IN"),
            company: company.clone(),
            sku: "BAR-174PH-15IN".to_string(),
            name: "17-4PH Stainless Round Bar 1.50\" Dia".to_string(),
            description: "AMS 5643 17-4PH Condition A stainless bar stock with full MTR"
                .to_string(),
            kind: ItemKind::RawBarStock,
            base_unit: Unit::In,
            uom_conversions: vec![UomConversion {
                from_unit: "BAR".to_string(),
                to_unit: "IN".to_string(),
                factor: dec("144"),
                alloy: Some("17-4PH".to_string()),
                density_lb_per_in3: Some(dec("0.2820")),
                cross_section_in2: Some(dec("1.7671")),
                saw_kerf_in: Some(dec("0.125")),
            }],
            standard_unit_cost_6dp: dec("3.416667"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("RP-MANIFOLD-01"),
            company: company.clone(),
            sku: "RP-MANIFOLD-01".to_string(),
            name: "Hydraulic Distribution Manifold Block".to_string(),
            description: "Precision 3-axis machined 6061-T6 hydraulic manifold with H7 spool bores"
                .to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("74.500000"),
            default_sell_price: dec("168.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("RP-MANIFOLD-01_Body_6061T6".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: BTreeMap::new(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];

    let bom = BomRecord {
        id: "BOM-RP-MANIFOLD-01".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        parent_item_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        alt_bom: "01".to_string(),
        valid_from: Some(open_date),
        valid_to: None,
        base_qty: Decimal::ONE,
        lines: vec![BomLineRecord {
            component_item_id: PartId::new("BAR-6061-2IN"),
            qty_per: dec("4.250"),
            unit: Unit::In,
            fixed_qty: false,
            component_scrap_pct: dec("2.5"),
            is_phantom: false,
            operation_seq: Some(10),
            is_optional: false,
            effective_from: None,
            effective_to: None,
            alt_group: None,
            usage_probability_pct: None,
            is_co_product: false,
            is_by_product: false,
        }],
    };

    let wc = WorkCenterRecord {
        id: "WC-HAAS-VF3".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        code: "WC-HAAS-VF3".to_string(),
        name: "Haas VF-3 3-Axis Vertical Machining Center".to_string(),
        daily_capacity_minutes: 960,
        shifts_per_day: 2,
        machine_count: 1,
        labor_rate_per_hr: dec("72.00"),
        setup_rate_per_hr: Some(dec("85.00")),
        machine_overhead_rate_per_hr: dec("58.00"),
        alternate_wc_id: None,
        equipment_ids: vec!["EQ-HAAS-VF3-01".to_string()],
    };

    let routing = RoutingRecord {
        id: "RT-RP-MANIFOLD-A".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        ops: vec![
            RoutingOpRecord {
                op_seq: 10,
                name: "CNC Rough & Finish Spool Bores".to_string(),
                work_center_id: "WC-HAAS-VF3".to_string(),
                setup_minutes: dec("35"),
                run_minutes_per_unit: dec("14"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
                inspection_plan_id: Some("IP-RP-MANIFOLD-A".to_string()),
            },
            RoutingOpRecord {
                op_seq: 20,
                name: "Deburr & Final Metrology Inspection".to_string(),
                work_center_id: "WC-HAAS-VF3".to_string(),
                setup_minutes: dec("15"),
                run_minutes_per_unit: dec("5"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                min_send_ahead: None,
                auto_release_on_confirm: false,
                inspection_plan_id: Some("IP-RP-MANIFOLD-A".to_string()),
            },
        ],
    };

    let wo_start = recent_ytd_date(today, 2);
    let wo_due = today + ChronoDuration::days(12);
    let wo_record = WorkOrderRecord {
        id: "WO-RP-2026-01".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        item_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        qty_ordered: dec("25"),
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: None,
        wbs_id: None,
        bom_id: Some(bom.id.clone()),
        routing_id: Some(routing.id.clone()),
        start_date: wo_start,
        due_date: wo_due,
        status: WorkOrderStatus::Released,
        cad_commit: None,
        quoted_total: Some(dec("4200.00")),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: "normal".to_string(),
        is_rush: false,
        ownership: bomcad_master::ExecutionOwnership::Native,
        components: Vec::new(),
    };

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant_rec)?;
        MasterStore::create(tx, &bin_rec)?;
        MasterStore::create(tx, &customer)?;
        MasterStore::create(tx, &vendor)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        MasterStore::create(tx, &bom)?;
        MasterStore::create(tx, &wc)?;
        MasterStore::create(tx, &routing)?;
        MasterStore::create(tx, &wo_record)?;
        Ok(())
    })?;

    let mut ops = OpsEngine::new(SAMPLE_SEEDER_WRITER);
    ops.register_work_center(WorkCenter {
        id: WorkCenterId::new("WC-HAAS-VF3"),
        plant: plant.clone(),
        name: wc.name.clone(),
        kind: WorkCenterKind::Cnc,
        daily_capacity_minutes: wc.daily_capacity_minutes,
        labor_rate_per_hr: wc.labor_rate_per_hr,
        machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
        currency: Currency::USD,
        cost_center: None,
        calendar: BusinessCalendar::standard_mon_fri("STD"),
    })?;
    ops.register_routing(Routing {
        id: RoutingId::new(&routing.id),
        part_id: routing.item_id.clone(),
        revision: routing.revision.clone(),
        plant: plant.clone(),
        operations: routing
            .ops
            .iter()
            .map(|op| RoutingOperation {
                seq: op.op_seq,
                work_center_id: WorkCenterId::new(&op.work_center_id),
                description: op.name.clone(),
                setup_minutes: op.setup_minutes,
                run_minutes_per_unit: op.run_minutes_per_unit,
                queue_minutes: Decimal::ZERO,
                min_send_ahead: op.min_send_ahead,
                auto_release_on_confirm: op.auto_release_on_confirm,
                linked_plate_or_guide: None,
            })
            .collect(),
    })?;
    ops.create_work_order(
        db.as_ref(),
        actor,
        CreateWorkOrderInput {
            id: WorkOrderId::new(&wo_record.id),
            company: company.clone(),
            plant: plant.clone(),
            part_id: wo_record.item_id.clone(),
            revision: wo_record.revision.clone(),
            planned_qty: Qty::new(wo_record.qty_ordered, Unit::Ea),
            routing_id: RoutingId::new(&routing.id),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("74.50")),
            planned_start: wo_start,
            planned_due: wo_due,
            git_commit: None,
            reservations: Vec::new(),
        },
    )?;
    ops.release_work_order(db.as_ref(), actor, &WorkOrderId::new(&wo_record.id), wo_start)?;

    const BORE: &str = "Dial bore gauge, 18–35 mm";
    const HEIGHT: &str = "Outside micrometer, 50–75 mm";
    const FLATNESS: &str = "Dial indicator and surface plate";
    let gauges = [
        ("BORE-01", BORE, "BG-1835-24"),
        ("MIC-01", HEIGHT, "OM-5075-82"),
        ("FLAT-01", FLATNESS, "DI-001-07"),
    ];
    let mut qm = QualityEngine::new(SAMPLE_SEEDER_WRITER);
    for (id, name, serial) in gauges {
        let gauge = GaugeRecord {
            gauge_id: id.into(),
            name: name.into(),
            serial_no: serial.into(),
            calibration_due_date: today + ChronoDuration::days(240),
            cert_ref: format!("CAL-{serial}"),
        };
        qm.register_gauge(db.as_ref(), actor, company.clone(), plant.clone(), gauge)?;
        db.append(&[EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &actor.id,
            SAMPLE_SEEDER_WRITER,
            "qm",
            id,
            "qm.gauge_meta",
            json!({
                "gauge_id": id,
                "calibrated_on": recent_ytd_date(today, 30),
                "status": "calibrated",
            }),
        )])?;
    }

    let plan = InspectionPlan {
        id: InspectionPlanId::new("IP-RP-MANIFOLD-A"),
        part_id: PartId::new("RP-MANIFOLD-01"),
        revision: Revision::new("A"),
        stage: InspectionStage::FinalFat,
        title: "Hydraulic Distribution Manifold Ballooned FAI Plan".to_string(),
        characteristics: vec![
            Characteristic::diameter(
                "B1",
                "Main Spool Bore Diameter",
                dec("25.000"),
                dec("-0.015"),
                dec("0.015"),
                Unit::Mm,
            )
            .with_critical(true)
            .with_method(BORE)
            .with_drawing_zone("B2"),
            Characteristic::bilateral(
                "B2",
                "Overall Manifold Height",
                dec("64.000"),
                dec("-0.050"),
                dec("0.050"),
                Unit::Mm,
            )
            .with_method(HEIGHT)
            .with_drawing_zone("C3"),
            Characteristic::gdt(
                "B3",
                "Port Face Flatness",
                CharacteristicKind::FlatnessGdt,
                dec("0.012"),
                Unit::Mm,
                vec!["A".to_string()],
            )
            .with_critical(true)
            .with_method(FLATNESS)
            .with_drawing_zone("A4"),
        ],
        required_digital_checks: Vec::new(),
        atex_certificate_ref: None,
    };
    plan.validate()?;
    let plan_ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &actor.id,
        SAMPLE_SEEDER_WRITER,
        "qm",
        plan.id.as_str(),
        "qm.plan_registered",
        json!({ "plan": plan }),
    );
    db.append(&[plan_ev])?;

    RemnantService::receive_bar(
        db.as_ref(),
        actor,
        SAMPLE_SEEDER_WRITER,
        ReceiveBarRequest {
            remnant_id: "REM-6061-001".to_string(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::new("BAR-6061-2IN"),
            alloy: "6061-T6".to_string(),
            cross_section: CrossSection::Round {
                diameter_in: dec("2.00"),
            },
            original_length_in: dec("96.00"),
            min_usable_length_in: dec("6.00"),
            saw_kerf_in: dec("0.125"),
            unit_cost_per_in: dec("1.333333"),
            currency: Currency::USD,
            heat_number: "HT-6061-8841A".to_string(),
            dfars_melt_country: Some("USA".to_string()),
            mtr_attachment_id: None,
            lot_id: Some(LotId::new("LOT-6061-8841A")),
            rack_location: "RACK-B1".to_string(),
            posting_date: receipt_date,
            reference: "PO-RP-BAR-101".to_string(),
        },
    )?;

    RemnantService::receive_bar(
        db.as_ref(),
        actor,
        SAMPLE_SEEDER_WRITER,
        ReceiveBarRequest {
            remnant_id: "REM-174PH-001".to_string(),
            company: company.clone(),
            plant: plant.clone(),
            part_id: PartId::new("BAR-174PH-15IN"),
            alloy: "17-4PH".to_string(),
            cross_section: CrossSection::Round {
                diameter_in: dec("1.50"),
            },
            original_length_in: dec("72.00"),
            min_usable_length_in: dec("5.00"),
            saw_kerf_in: dec("0.125"),
            unit_cost_per_in: dec("3.416667"),
            currency: Currency::USD,
            heat_number: "HT-174PH-3910C".to_string(),
            dfars_melt_country: Some("USA".to_string()),
            mtr_attachment_id: None,
            lot_id: Some(LotId::new("LOT-174PH-3910C")),
            rack_location: "RACK-B2".to_string(),
            posting_date: receipt_date,
            reference: "PO-RP-BAR-102".to_string(),
        },
    )?;

    let ws = open_books_workspace(tenant_dir, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "RP-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening shop checking, CNC & CMM equipment, loans & equity".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("84200.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("210000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1510".to_string(),
                    amount: dec("38000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("122000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("210200.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )?;

    Ok((
        json!({
            "items": items.len(),
            "work_center": wc.id,
            "work_order": wo_record.id,
            "gauge_ids": gauges.map(|(id, _, _)| id),
            "inspection_plan_id": "IP-RP-MANIFOLD-A",
            "remnants": 2,
            "cad_file_id": cad_file.file_id,
        }),
        vec![cad_file],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{resolve_sample_spec, seed_sample_workspace_db};
    use bomcad_quality::service::{
        ListInspectionsQuery, ListPlansQuery, QualityCaller, QualityCompanyQuery, list_gauges,
        list_inspections, list_plans, record_inspection,
    };

    #[test]
    fn redstone_can_inspect_each_feature_with_its_calibrated_tool() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Arc::new(TenantDb::open(tmp.path().join("workspace.sqlite")).unwrap());
        let spec = resolve_sample_spec("cnc_job_shop").unwrap();
        let today = chrono::Utc::now().date_naive();
        let seeded = seed_sample_workspace_db(
            spec,
            spec.default_slug,
            tmp.path(),
            &db,
            spec.default_legal_name,
            "owner",
            "Pat Turner",
            Some(today),
        )
        .unwrap();
        let caller = QualityCaller {
            actor: Actor::system_admin("owner"),
            user_id: "owner".into(),
            display_name: "Pat Turner".into(),
            is_agent: false,
        };
        let company = Some(spec.company_code.to_string());
        let gauges = list_gauges(
            &db,
            &caller,
            &QualityCompanyQuery {
                company: company.clone(),
            },
        )
        .unwrap();
        let plans = list_plans(
            &db,
            &caller,
            &ListPlansQuery {
                company: company.clone(),
                part_id: Some("RP-MANIFOLD-01".into()),
            },
        )
        .unwrap();
        let plan = &plans["plans"][0];
        let order = seeded["seeded"]["work_order"].as_str().unwrap();
        let readings = [
            ("BORE-01", "25.007"),
            ("MIC-01", "64.032"),
            ("FLAT-01", "0.008"),
        ];
        let mut measurements = Vec::new();
        for (i, (id, reading)) in readings.into_iter().enumerate() {
            let feature = &plan["characteristics"][i];
            let gauge = gauges["gauges"]
                .as_array()
                .unwrap()
                .iter()
                .find(|g| g["gauge_id"] == id)
                .unwrap();
            assert_eq!(feature["measurement_method"], gauge["name"]);
            assert_eq!(gauge["status"], "calibrated");
            measurements.push(json!({
                "characteristic_id": feature["id"],
                "gauge_id": id,
                "measured_value": reading
            }));
        }
        let request = serde_json::from_value(json!({
            "company": company, "work_order_id": order, "plan_id": plan["plan_id"],
            "inspected_at": today, "measurements": measurements
        }))
        .unwrap();
        let result = record_inspection(&db, &caller, request).unwrap();
        assert_eq!(result.data["inspection"]["passed"], true);
        let list = list_inspections(
            &db,
            &caller,
            &ListInspectionsQuery {
                company,
                work_order_id: Some(order.into()),
            },
        )
        .unwrap();
        let status = &list["certificates"][order];
        assert_eq!(status["ready"], true, "{status}");
        assert_eq!(status["measurement_count"], 3);
    }
}
