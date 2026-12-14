use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances,
};
use bomcad_erp_core::{
    AccountCode, Actor, BusinessCalendar, CompanyCode, Currency, CustomerId, LotId, PartId,
    PlantId, Qty, Revision, StorageLocation, Unit, VendorId,
};
use bomcad_ledger::{LedgerService, MovementRequest};
use bomcad_master::{
    BomLineRecord, BomRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord, MasterStore,
    MrpLotSizing, MrpType, PlannedOrderKind, PlannedOrderRecord, PlannedOrderStatus,
    PlanningStrategy, PlantMrpSettings, PlantRecord, PoLineRecord, PostalAddress,
    PurchaseOrderRecord, PurchaseOrderStatus, RoutingOpRecord, RoutingRecord, SalesOrderLineRecord,
    SalesOrderRecord, SalesOrderStatus, SpecialProcurement, VendorRecord, WorkCenterRecord,
    WorkOrderComponentRecord, WorkOrderRecord, WorkOrderStatus,
};
use bomcad_ops::{
    ComponentReservation, CreateWorkOrderInput, OpsEngine, Routing, RoutingId, RoutingOperation,
    WorkCenter, WorkCenterId, WorkCenterKind, WorkOrderId,
};
use bomcad_platform_db::TenantDb;
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_sales::{SalesOrder, SalesOrderLine};
use chrono::{Duration as ChronoDuration, NaiveDate};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::helpers::{
    SeededTenantFile, build_ledger_policy_for_items, build_procedural_mesh_bytes, dec,
    open_books_workspace, persist_sample_mesh_file, recent_ytd_date,
};
use crate::{SAMPLE_SEEDER_WRITER, SampleResult};

pub(crate) fn seed_enterprise_mfg_workspace(
    tenant_dir: &Path,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let p100 = PlantId::new("P100");
    let p200 = PlantId::new("P200");
    let open_date = recent_ytd_date(today, 14);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = build_procedural_mesh_bytes("enterprise_mfg")?;
    let cad_file = persist_sample_mesh_file(
        tenant_dir,
        slug,
        db,
        company,
        &actor.id,
        "mhc-valve-assy.mesh",
        &mesh_bytes,
        Some("item"),
        Some("MHC-VALVE-ASSY"),
    )?;

    let plants = vec![
        PlantRecord {
            plant_id: p100.clone(),
            company: company.clone(),
            name: "Milwaukee Hydraulic Assembly Plant".to_string(),
            address: PostalAddress {
                street: "900 Harbor Industrial Blvd".to_string(),
                street2: None,
                city: "Milwaukee".to_string(),
                state: "WI".to_string(),
                postal_code: "53204".to_string(),
                country_iso2: "US".to_string(),
            },
            country_iso2: "US".to_string(),
            timezone: "America/Chicago".to_string(),
            calendar_code: "STD".to_string(),
        },
        PlantRecord {
            plant_id: p200.clone(),
            company: company.clone(),
            name: "Stuttgart Precision Valve Works".to_string(),
            address: PostalAddress {
                street: "Industriestrasse 44".to_string(),
                street2: None,
                city: "Stuttgart".to_string(),
                state: "BW".to_string(),
                postal_code: "70565".to_string(),
                country_iso2: "DE".to_string(),
            },
            country_iso2: "DE".to_string(),
            timezone: "Europe/Berlin".to_string(),
            calendar_code: "STD".to_string(),
        },
    ];

    let customer = CustomerRecord {
        id: CustomerId::new("C-NORTHSTAR"),
        company: company.clone(),
        code: "C-NORTHSTAR".to_string(),
        name: "Northstar Heavy Equipment Inc.".to_string(),
        email: Some("supplychain@northstarheavy.example".to_string()),
        phone: Some("414-555-0190".to_string()),
        sms_opt_in: false,
        billing_address: None,
        shipping_address: None,
        payment_terms_days: 45,
        credit_limit: Some(dec("250000")),
        tax_exempt: true,
        exemption_cert_no: Some("WI-OEM-77201".to_string()),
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
        id: VendorId::new("V-FORGE"),
        company: company.clone(),
        code: "V-FORGE".to_string(),
        name: "Great Lakes Forgings GmbH".to_string(),
        email: Some("orders@glforgings.example".to_string()),
        phone: Some("414-555-0133".to_string()),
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

    let mut cast_mrp = BTreeMap::new();
    cast_mrp.insert(
        "P200".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M02".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("25"),
            lead_time_days: 10,
            preferred_vendor_id: Some(VendorId::new("V-FORGE")),
            ..PlantMrpSettings::default()
        },
    );

    let mut spool_mrp = BTreeMap::new();
    spool_mrp.insert(
        "P200".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M02".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("15"),
            lead_time_days: 5,
            ..PlantMrpSettings::default()
        },
    );
    spool_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("15"),
            lead_time_days: 7,
            special_procurement: SpecialProcurement::StoTransfer40,
            source_plant: Some(p200.clone()),
            ..PlantMrpSettings::default()
        },
    );

    let mut sol_mrp = BTreeMap::new();
    sol_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::VB,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::FX,
            fixed_lot_size: Some(dec("50")),
            reorder_point: Some(dec("40")),
            safety_stock: dec("20"),
            lead_time_days: 8,
            preferred_vendor_id: Some(VendorId::new("V-FORGE")),
            ..PlantMrpSettings::default()
        },
    );

    let mut valve_mrp = BTreeMap::new();
    valve_mrp.insert(
        "P100".to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::PD,
            mrp_controller: "M01".to_string(),
            planning_strategy: PlanningStrategy::PlanningWithFinalAssembly40,
            lot_sizing: MrpLotSizing::EX,
            safety_stock: dec("10"),
            lead_time_days: 4,
            ..PlantMrpSettings::default()
        },
    );

    let items = vec![
        ItemRecord {
            id: PartId::new("MHC-CAST-01"),
            company: company.clone(),
            sku: "MHC-CAST-01".to_string(),
            name: "Ductile Iron Valve Body Casting".to_string(),
            description: "ASTM A536 65-45-12 ductile iron rough valve housing casting".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("48.000000"),
            default_sell_price: Decimal::ZERO,
            revenue_account: None,
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("MHC-CAST-01_Valve_Body".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: cast_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-SPOOL-01"),
            company: company.clone(),
            sku: "MHC-SPOOL-01".to_string(),
            name: "Hardened Proportional Spool Core".to_string(),
            description: "5-axis precision turned & honed valve spool machined in Stuttgart (P200)"
                .to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("92.000000"),
            default_sell_price: dec("185.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("MHC-SPOOL-01_Spool_Cap".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: spool_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-SOL-01"),
            company: company.clone(),
            sku: "MHC-SOL-01".to_string(),
            name: "24VDC Proportional Solenoid Coil".to_string(),
            description: "IP67 sealed 24VDC PWM proportional actuator coil".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("36.500000"),
            default_sell_price: dec("78.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("MHC-SOL-01_Proportional_Coil_A".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: sol_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("MHC-VALVE-ASSY"),
            company: company.clone(),
            sku: "MHC-VALVE-ASSY".to_string(),
            name: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            description: "350-bar proportional directional control valve assembled & tested in Milwaukee (P100)".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("245.000000"),
            default_sell_price: dec("590.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("MHC-CAST-01_Valve_Body".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: valve_mrp,
            revision: Some(Revision::new("A")),
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
    ];

    let bom_line = |part: &str, qty: &str| BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: dec(qty),
        unit: Unit::Ea,
        component_scrap_pct: Decimal::ZERO,
        is_phantom: false,
        operation_seq: Some(10),
        is_optional: false,
        effective_from: None,
        effective_to: None,
        alt_group: None,
        usage_probability_pct: None,
        is_co_product: false,
        is_by_product: false,
    };

    let boms = vec![
        BomRecord {
            id: "BOM-MHC-VALVE-P100".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            parent_item_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![
                bom_line("MHC-SPOOL-01", "1"),
                bom_line("MHC-SOL-01", "2"),
            ],
        },
        BomRecord {
            id: "BOM-MHC-SPOOL-P200".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            parent_item_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("MHC-CAST-01", "1")],
        },
    ];

    let wcs = vec![
        WorkCenterRecord {
            id: "WC-CNC-5X".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            code: "WC-CNC-5X".to_string(),
            name: "DMG Mori 5-Axis Machining Cell".to_string(),
            daily_capacity_minutes: 960,
            shifts_per_day: 2,
            machine_count: 2,
            labor_rate_per_hr: dec("78.00"),
            setup_rate_per_hr: Some(dec("92.00")),
            machine_overhead_rate_per_hr: dec("95.00"),
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-DMG-5X-01".to_string(), "EQ-DMG-5X-02".to_string()],
        },
        WorkCenterRecord {
            id: "WC-ASM-01".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            code: "WC-ASM-01".to_string(),
            name: "Milwaukee Valve Final Assembly & Test Bench".to_string(),
            daily_capacity_minutes: 480,
            shifts_per_day: 1,
            machine_count: 2,
            labor_rate_per_hr: dec("64.00"),
            setup_rate_per_hr: None,
            machine_overhead_rate_per_hr: dec("42.00"),
            alternate_wc_id: None,
            equipment_ids: vec!["EQ-HYDRO-TEST-01".to_string()],
        },
    ];

    let routings = vec![
        RoutingRecord {
            id: "RT-MHC-SPOOL-A".to_string(),
            company: company.clone(),
            plant_id: p200.clone(),
            item_id: PartId::new("MHC-SPOOL-01"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "5-Axis Precision Turn & Hone Spool".to_string(),
                work_center_id: "WC-CNC-5X".to_string(),
                setup_minutes: dec("45"),
                run_minutes_per_unit: dec("18"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: None,
            }],
        },
        RoutingRecord {
            id: "RT-MHC-VALVE-A".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            item_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            ops: vec![RoutingOpRecord {
                op_seq: 10,
                name: "Valve Final Assembly & 350-Bar Bench Test".to_string(),
                work_center_id: "WC-ASM-01".to_string(),
                setup_minutes: dec("30"),
                run_minutes_per_unit: dec("22"),
                is_outside_process: false,
                subcontract_vendor_id: None,
                outside_min_lot_charge: None,
                outside_per_unit_charge: None,
                inspection_plan_id: None,
            }],
        },
    ];

    let planned_orders = vec![
        PlannedOrderRecord {
            id: "PLO-MH-001".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            part_id: PartId::new("MHC-VALVE-ASSY"),
            segment: None,
            kind: PlannedOrderKind::Make,
            qty: dec("20"),
            start_date: today + ChronoDuration::days(2),
            due_date: today + ChronoDuration::days(9),
            firmed: false,
            root_pegging_ref: Some("SO-MH-8001".to_string()),
            source_plant: None,
            status: PlannedOrderStatus::Planned,
            converted_ref: None,
        },
        PlannedOrderRecord {
            id: "PLO-MH-002".to_string(),
            company: company.clone(),
            plant_id: p100.clone(),
            part_id: PartId::new("MHC-SPOOL-01"),
            segment: None,
            kind: PlannedOrderKind::Transfer,
            qty: dec("20"),
            start_date: today + ChronoDuration::days(1),
            due_date: today + ChronoDuration::days(6),
            firmed: true,
            root_pegging_ref: Some("SO-MH-8001".to_string()),
            source_plant: Some(p200.clone()),
            status: PlannedOrderStatus::Firmed,
            converted_ref: None,
        },
    ];

    let po_due = today + ChronoDuration::days(7);
    let po_master = PurchaseOrderRecord {
        id: "PO-MH-5001".to_string(),
        company: company.clone(),
        plant_id: p200.clone(),
        vendor_id: VendorId::new("V-FORGE"),
        order_date: recent_ytd_date(today, 3),
        expected_date: Some(po_due),
        currency: Currency::USD,
        is_subcontract: false,
        parent_wo_id: None,
        status: PurchaseOrderStatus::Issued,
        lines: vec![PoLineRecord {
            line_no: 1,
            item_id: PartId::new("MHC-CAST-01"),
            description: "Ductile Iron Valve Body Casting".to_string(),
            unit_cost: dec("48.000000"),
            unit: Unit::Ea,
            qty_ordered: dec("40"),
            qty_received: Decimal::ZERO,
            require_mtr_cert: true,
            item_category: "stock".to_string(),
            expense_account: None,
            cost_center: None,
            vendor_promise_date: None,
            work_order_id: None,
            wbs_id: None,
            required_date: None,
            vendor_confirmed_date: None,
        }],
        landed_cost_charges: Vec::new(),
        required_date: None,
        vendor_confirmed_date: None,
        vendor_ack_status: None,
        carrier: None,
        tracking_number: None,
        expedite_notes: Vec::new(),
    };

    let so_due = today + ChronoDuration::days(14);
    let so_master = SalesOrderRecord {
        id: "SO-MH-8001".to_string(),
        company: company.clone(),
        plant_id: p100.clone(),
        customer_id: CustomerId::new("C-NORTHSTAR"),
        customer_po: Some("NS-PO-2026-4418".to_string()),
        order_date: recent_ytd_date(today, 2),
        requested_date: Some(so_due),
        currency: Currency::USD,
        payment_terms_days: 45,
        bill_to: None,
        ship_to: None,
        status: SalesOrderStatus::Confirmed,
        lines: vec![SalesOrderLineRecord {
            line_no: 1,
            item_id: PartId::new("MHC-VALVE-ASSY"),
            description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            qty_ordered: dec("30"),
            qty_shipped: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("590.00"),
            requested_date: Some(so_due),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        }],
        delivery_block: None,
        billing_block: None,
        credit_status: None,
        partners: None,
        notes: Vec::new(),
    };

    let wo_start = today;
    let wo_due = today + ChronoDuration::days(6);
    let wo_qty = dec("12");
    let item_lookup: BTreeMap<&str, &ItemRecord> =
        items.iter().map(|it| (it.id.as_str(), it)).collect();
    let valve_bom_lines = boms
        .iter()
        .find(|b| b.id == "BOM-MHC-VALVE-P100")
        .map(|b| b.lines.as_slice())
        .unwrap_or(&[]);
    let wo_components: Vec<WorkOrderComponentRecord> = valve_bom_lines
        .iter()
        .map(|line| {
            let desc = item_lookup
                .get(line.component_item_id.as_str())
                .map(|it| it.name.clone())
                .unwrap_or_else(|| line.component_item_id.as_str().to_string());
            WorkOrderComponentRecord {
                part_id: line.component_item_id.clone(),
                description: desc,
                qty_required: (line.qty_per * wo_qty).normalize(),
                qty_issued: Decimal::ZERO,
                unit: line.unit,
            }
        })
        .collect();
    let wo_reservations: Vec<ComponentReservation> = valve_bom_lines
        .iter()
        .map(|line| {
            let std_cost = item_lookup
                .get(line.component_item_id.as_str())
                .map(|it| it.standard_unit_cost_6dp)
                .unwrap_or(Decimal::ZERO);
            ComponentReservation {
                part_id: line.component_item_id.clone(),
                required_qty: Qty::new((line.qty_per * wo_qty).normalize(), line.unit),
                issued_qty: Decimal::ZERO,
                unit_standard_cost: std_cost,
                storage_location: StorageLocation::new("WH-MKE"),
                backflush: false,
            }
        })
        .collect();

    let wo_master = WorkOrderRecord {
        id: "WO-MH-3001".to_string(),
        company: company.clone(),
        plant_id: p100.clone(),
        item_id: PartId::new("MHC-VALVE-ASSY"),
        revision: Revision::new("A"),
        qty_ordered: wo_qty,
        qty_completed: Decimal::ZERO,
        qty_scrapped: Decimal::ZERO,
        qty_remake: Decimal::ZERO,
        sales_order_id: Some("SO-MH-8001".to_string()),
        wbs_id: None,
        bom_id: Some("BOM-MHC-VALVE-P100".to_string()),
        routing_id: Some("RT-MHC-VALVE-A".to_string()),
        start_date: wo_start,
        due_date: wo_due,
        status: WorkOrderStatus::Released,
        cad_commit: None,
        quoted_total: Some(dec("7080.00")),
        actual_material_cost: Decimal::ZERO,
        actual_labor_cost: Decimal::ZERO,
        actual_overhead_cost: Decimal::ZERO,
        actual_outside_cost: Decimal::ZERO,
        actual_scrap_cost: Decimal::ZERO,
        priority: "normal".to_string(),
        is_rush: false,
        components: wo_components,
    };

    db.with_writer_tx(|tx| {
        for p in &plants {
            MasterStore::create(tx, p)?;
        }
        MasterStore::create(tx, &customer)?;
        MasterStore::create(tx, &vendor)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        for bom in &boms {
            MasterStore::create(tx, bom)?;
        }
        for wc in &wcs {
            MasterStore::create(tx, wc)?;
        }
        for rt in &routings {
            MasterStore::create(tx, rt)?;
        }
        for plo in &planned_orders {
            MasterStore::create(tx, plo)?;
        }
        MasterStore::create(tx, &po_master)?;
        MasterStore::create(tx, &so_master)?;
        MasterStore::create(tx, &wo_master)?;
        Ok(())
    })?;

    let policy = build_ledger_policy_for_items(company, &items);
    let receipts = [
        (&p200, "WH-STG", "MHC-CAST-01", "60", "48.00", "LOT-CAST-2601"),
        (&p200, "WH-STG", "MHC-SPOOL-01", "28", "92.00", "LOT-SPL-P200"),
        (&p100, "WH-MKE", "MHC-SPOOL-01", "18", "92.00", "LOT-SPL-P100"),
        (&p100, "WH-MKE", "MHC-SOL-01", "55", "36.50", "LOT-SOL-2601"),
        (&p100, "WH-MKE", "MHC-VALVE-ASSY", "14", "245.00", "LOT-VLV-2601"),
    ];
    for (pl, sloc, part, qty, cost, lot) in receipts {
        let mut mv = MovementRequest::goods_receipt_po(
            company.clone(),
            pl.clone(),
            StorageLocation::new(sloc),
            PartId::new(part),
            Qty::new(dec(qty), Unit::Ea),
            dec(cost),
            receipt_date,
            format!("INIT-{part}"),
        );
        mv.lot_id = Some(LotId::new(lot));
        LedgerService::post_movement(db.as_ref(), actor, &policy, mv)?;
    }

    let mut po_dom = PurchaseOrder::draft(
        "PO-MH-5001",
        company.clone(),
        p200.clone(),
        VendorId::new("V-FORGE"),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        None,
        vec![PoLine {
            line_no: 1,
            part_id: PartId::new("MHC-CAST-01"),
            description: "Ductile Iron Valve Body Casting".to_string(),
            ordered_qty: dec("40"),
            received_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            unit_price: dec("48.000000"),
            weight_kg_per_unit: Some(dec("6.4")),
            wbs_id: None,
            expected_delivery: Some(po_due),
        }],
        actor,
        db.as_ref(),
        SAMPLE_SEEDER_WRITER,
    )?;
    po_dom.approve(actor, db.as_ref(), SAMPLE_SEEDER_WRITER)?;

    SalesOrder::create(
        "SO-MH-8001",
        company.clone(),
        p100.clone(),
        CustomerId::new("C-NORTHSTAR"),
        None,
        Some("NS-PO-2026-4418".to_string()),
        Currency::USD,
        Currency::USD,
        Decimal::ONE,
        recent_ytd_date(today, 2),
        so_due,
        vec![SalesOrderLine {
            line_no: 1,
            part_id: PartId::new("MHC-VALVE-ASSY"),
            description: "Proportional 4-Way Hydraulic Control Valve".to_string(),
            ordered_qty: dec("30"),
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: Unit::Ea,
            list_unit_price: dec("590.00"),
            discount_pct: Decimal::ZERO,
            net_unit_price: dec("590.00"),
            line_total: dec("17700.00"),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(p100.clone()),
            fulfillment_path: None,
            promised_date: Some(so_due),
        }],
        None,
        actor,
        db.as_ref(),
        SAMPLE_SEEDER_WRITER,
    )?;

    let mut ops = OpsEngine::new(SAMPLE_SEEDER_WRITER);
    let cal = BusinessCalendar::standard_mon_fri("STD");
    for wc in &wcs {
        ops.register_work_center(WorkCenter {
            id: WorkCenterId::new(&wc.id),
            plant: wc.plant_id.clone(),
            name: wc.name.clone(),
            kind: WorkCenterKind::Cnc,
            daily_capacity_minutes: wc.daily_capacity_minutes,
            labor_rate_per_hr: wc.labor_rate_per_hr,
            machine_rate_per_hr: wc.machine_overhead_rate_per_hr,
            currency: Currency::USD,
            cost_center: None,
            calendar: cal.clone(),
        })?;
    }
    for rt in &routings {
        ops.register_routing(Routing {
            id: RoutingId::new(&rt.id),
            part_id: rt.item_id.clone(),
            revision: rt.revision.clone(),
            plant: rt.plant_id.clone(),
            operations: rt
                .ops
                .iter()
                .map(|op| RoutingOperation {
                    seq: op.op_seq,
                    work_center_id: WorkCenterId::new(&op.work_center_id),
                    description: op.name.clone(),
                    setup_minutes: op.setup_minutes,
                    run_minutes_per_unit: op.run_minutes_per_unit,
                    queue_minutes: Decimal::ZERO,
                    linked_plate_or_guide: None,
                })
                .collect(),
        })?;
    }
    ops.create_work_order(
        db.as_ref(),
        actor,
        CreateWorkOrderInput {
            id: WorkOrderId::new("WO-MH-3001"),
            company: company.clone(),
            plant: p100.clone(),
            part_id: PartId::new("MHC-VALVE-ASSY"),
            revision: Revision::new("A"),
            planned_qty: Qty::new(dec("12"), Unit::Ea),
            routing_id: RoutingId::new("RT-MHC-VALVE-A"),
            wbs_id: None,
            currency: Currency::USD,
            functional_currency: Currency::USD,
            fx_rate: Decimal::ONE,
            standard_unit_cost: Some(dec("245.00")),
            planned_start: wo_start,
            planned_due: wo_due,
            git_commit: None,
            reservations: wo_reservations,
        },
    )?;
    ops.release_work_order(db.as_ref(), actor, &WorkOrderId::new("WO-MH-3001"), wo_start)?;

    let ws = open_books_workspace(tenant_dir, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "MH-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening multi-plant cash, PP&E, long-term debt & common stock".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("425000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("1280000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "2500".to_string(),
                    amount: dec("540000.00"),
                    side: Some("credit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("1165000.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )?;

    Ok((
        json!({
            "plants": ["P100", "P200"],
            "items": items.len(),
            "boms": boms.len(),
            "work_centers": wcs.len(),
            "planned_orders": planned_orders.len(),
            "purchase_order": "PO-MH-5001",
            "sales_order": "SO-MH-8001",
            "work_order": "WO-MH-3001",
            "cad_file_id": cad_file.file_id,
        }),
        vec![cad_file],
    ))
}
