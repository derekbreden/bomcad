use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    ActionSignOff, OpeningBalanceLine, OpeningBalanceRequest, record_opening_balances,
};
use bomcad_copilots::{ProposalBus, StageProposalRequest, VerificationContext};
use bomcad_erp_core::contracts::{ProposalSource, WorkspaceArea};
use bomcad_erp_core::{
    AccountCode, Actor, BinId, CompanyCode, Currency, CustomerId, LotId, PartId, PlantId, Qty,
    Revision, Role, StorageLocation, Unit, VendorId,
};
use bomcad_ledger::{LedgerService, MovementRequest};
use bomcad_master::{
    AbcClass, BomLineRecord, BomRecord, CustomerRecord, Form1099Type, ItemKind, ItemRecord,
    MasterStore, MrpLotSizing, MrpType, PlanningStrategy, PlantMrpSettings, PlantRecord,
    PostalAddress, VendorRecord, WarehouseBinRecord,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration as ChronoDuration, NaiveDate};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::SampleResult;
use crate::helpers::{
    SeededTenantFile, build_ledger_policy_for_items, dec, open_books_workspace,
    persist_sample_mesh_file, recent_ytd_date,
};

pub(crate) fn seed_hardware_d2c_workspace(
    tenant_dir: &Path,
    slug: &str,
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let plant = PlantId::new("SP-US01");
    let sloc = StorageLocation::new("WH-MAIN");
    let open_date = recent_ytd_date(today, 10);
    let receipt_date = recent_ytd_date(today, 5);

    let mesh_bytes = include_bytes!("../../../examples/ranch-monitor/cad/ranch-monitor.mesh");
    let cad_file = persist_sample_mesh_file(
        tenant_dir,
        slug,
        db,
        company,
        &actor.id,
        "ranch-monitor.mesh",
        mesh_bytes,
        Some("item"),
        Some("SP-UNIT-01"),
    )?;

    let plant_rec = PlantRecord {
        plant_id: plant.clone(),
        company: company.clone(),
        name: "Austin Hardware Assembly Lab".to_string(),
        address: PostalAddress {
            street: "412 Industrial Pkwy Suite B".to_string(),
            street2: None,
            city: "Austin".to_string(),
            state: "TX".to_string(),
            postal_code: "78745".to_string(),
            country_iso2: "US".to_string(),
        },
        country_iso2: "US".to_string(),
        timezone: "America/Chicago".to_string(),
        calendar_code: "STD".to_string(),
    };
    let bin_rec = WarehouseBinRecord {
        id: "BIN-SP-A01".to_string(),
        company: company.clone(),
        plant_id: plant.clone(),
        sloc: sloc.clone(),
        zone: "A-ELECTRONICS".to_string(),
        bin_code: BinId::new("A-01-01"),
        barcode: Some("SP-A0101".to_string()),
        max_weight_kg: Some(dec("250")),
        abc_class: Some(AbcClass::A),
        active: true,
    };
    let vendors = vec![
        VendorRecord {
            id: VendorId::new("V-CIRCUIT"),
            company: company.clone(),
            code: "V-CIRCUIT".to_string(),
            name: "Pacific PCBA Foundry LLC".to_string(),
            email: Some("orders@pacificpcba.example".to_string()),
            phone: Some("512-555-0148".to_string()),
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
        },
        VendorRecord {
            id: VendorId::new("V-MOLD"),
            company: company.clone(),
            code: "V-MOLD".to_string(),
            name: "Sierra Additive & CNC Inc.".to_string(),
            email: Some("sales@sierraadditive.example".to_string()),
            phone: Some("512-555-0192".to_string()),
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
        },
    ];
    let ranch_address = PostalAddress {
        street: "1902 Loop 289 W".to_string(),
        street2: None,
        city: "Lubbock".to_string(),
        state: "TX".to_string(),
        postal_code: "79416".to_string(),
        country_iso2: "US".to_string(),
    };
    let customer = CustomerRecord {
        id: CustomerId::new("C-RANCH"),
        company: company.clone(),
        code: "C-RANCH".to_string(),
        name: "High Plains Ranch Supply".to_string(),
        email: Some("ap@highplainsranch.example".to_string()),
        phone: Some("806-555-0174".to_string()),
        sms_opt_in: false,
        billing_address: Some(ranch_address.clone()),
        shipping_address: Some(ranch_address),
        payment_terms_days: 30,
        credit_limit: Some(dec("25000")),
        tax_exempt: false,
        exemption_cert_no: None,
        saved_payment_ref: None,
        properties: Vec::new(),
        credit_hold: false,
        delivery_block: None,
        billing_block: None,
        contacts: Vec::new(),
        customer_tier: None,
        price_list_id: None,
    };

    let mut pcba_mrp = BTreeMap::new();
    pcba_mrp.insert(
        plant.as_str().to_string(),
        PlantMrpSettings {
            mrp_type: MrpType::VB,
            mrp_controller: "HW1".to_string(),
            planning_strategy: PlanningStrategy::MakeToStock10,
            lot_sizing: MrpLotSizing::FX,
            fixed_lot_size: Some(dec("50")),
            reorder_point: Some(dec("30")),
            safety_stock: dec("15"),
            lead_time_days: 14,
            preferred_vendor_id: Some(VendorId::new("V-CIRCUIT")),
            ..PlantMrpSettings::default()
        },
    );

    let adapter = ItemRecord {
        id: PartId::new("SP-WP-MOUNT"),
        company: company.clone(),
        sku: "SP-WP-MOUNT".to_string(),
        name: "Pump adapter plate".to_string(),
        description: "Through-drilled mounting plate for a water pump".to_string(),
        kind: ItemKind::Manufactured,
        base_unit: Unit::Ea,
        uom_conversions: Vec::new(),
        standard_unit_cost_6dp: dec("14.000000"),
        default_sell_price: dec("22.00"),
        revenue_account: Some(AccountCode::new("4000")),
        cogs_account: Some(AccountCode::new("5000")),
        inventory_account: Some(AccountCode::new("1320")),
        service_tax_category: None,
        cad_part_id: None,
        cad_file: None,
        cad_digest: None,
        min_remaining_shelf_life_days: None,
        total_shelf_life_days: None,
        valuation_method: Some("fifo".to_string()),
        plant_mrp: BTreeMap::new(),
        revision: Some(Revision::new("A")),
        material_status: None,
        purchasing_group: None,
        procurement_type: None,
    };
    let items = vec![
        ItemRecord {
            id: PartId::new("SP-WP-BLANK"),
            sku: "SP-WP-BLANK".to_string(),
            name: "6061-T6 blank, 160 × 100 × 8 mm".to_string(),
            description: "Aluminum plate stock for the pump adapter".to_string(),
            kind: ItemKind::Purchased,
            standard_unit_cost_6dp: dec("10.000000"),
            default_sell_price: dec("14.00"),
            inventory_account: Some(AccountCode::new("1300")),
            revision: None,
            ..adapter.clone()
        },
        adapter,
        ItemRecord {
            id: PartId::new("SP-ENC-01"),
            company: company.clone(),
            sku: "SP-ENC-01".to_string(),
            name: "ASA Weatherproof Enclosure".to_string(),
            description: "UV-stabilized ASA telemetry housing with silicone gasket groove"
                .to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("14.250000"),
            default_sell_price: dec("29.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("SP-ENC-01".to_string()),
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
        ItemRecord {
            id: PartId::new("SP-PCBA-01"),
            company: company.clone(),
            sku: "SP-PCBA-01".to_string(),
            name: "LoRaWAN Mainboard Rev B".to_string(),
            description: "915 MHz LoRaWAN + solar MPPT sensor controller PCB assembly".to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("28.500000"),
            default_sell_price: dec("58.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("SP-PCBA-01".to_string()),
            cad_file: Some(cad_file.file_id.clone()),
            cad_digest: Some(cad_file.sha256.clone()),
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".to_string()),
            plant_mrp: pcba_mrp,
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        },
        ItemRecord {
            id: PartId::new("SP-CLAMP-01"),
            company: company.clone(),
            sku: "SP-CLAMP-01".to_string(),
            name: "6061 Mount Clamp".to_string(),
            description: "CNC-milled 6061-T6 tank rim mounting clamp with stainless fasteners"
                .to_string(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("9.750000"),
            default_sell_price: dec("22.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1300")),
            service_tax_category: None,
            cad_part_id: Some("SP-CLAMP-01".to_string()),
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
        ItemRecord {
            id: PartId::new("SP-CORE-01"),
            company: company.clone(),
            sku: "SP-CORE-01".to_string(),
            name: "Sealed Telemetry Core Subassembly".to_string(),
            description: "Conformal-coated LoRaWAN mainboard potted in ASA enclosure".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("46.500000"),
            default_sell_price: dec("94.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("SP-CORE-01".to_string()),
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
        ItemRecord {
            id: PartId::new("SP-UNIT-01"),
            company: company.clone(),
            sku: "SP-UNIT-01".to_string(),
            name: "Ranch Water Monitor Assembly".to_string(),
            description: "Complete solar LoRaWAN ranch water-trough telemetry monitor".to_string(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: Vec::new(),
            standard_unit_cost_6dp: dec("64.000000"),
            default_sell_price: dec("189.00"),
            revenue_account: Some(AccountCode::new("4000")),
            cogs_account: Some(AccountCode::new("5000")),
            inventory_account: Some(AccountCode::new("1320")),
            service_tax_category: None,
            cad_part_id: Some("SP-UNIT-01".to_string()),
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

    let bom_line = |part: &str, qty: &str| BomLineRecord {
        component_item_id: PartId::new(part),
        qty_per: dec(qty),
        unit: Unit::Ea,
        fixed_qty: false,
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
            id: "BOM-SP-WP-MOUNT".to_string(),
            company: company.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new("SP-WP-MOUNT"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("SP-WP-BLANK", "1")],
        },
        BomRecord {
            id: "BOM-SP-UNIT-01".to_string(),
            company: company.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new("SP-UNIT-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("SP-CORE-01", "1"), bom_line("SP-CLAMP-01", "1")],
        },
        BomRecord {
            id: "BOM-SP-CORE-01".to_string(),
            company: company.clone(),
            plant_id: plant.clone(),
            parent_item_id: PartId::new("SP-CORE-01"),
            revision: Revision::new("A"),
            alt_bom: "01".to_string(),
            valid_from: Some(open_date),
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![bom_line("SP-ENC-01", "1"), bom_line("SP-PCBA-01", "1")],
        },
    ];

    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant_rec)?;
        MasterStore::create(tx, &bin_rec)?;
        for v in &vendors {
            MasterStore::create(tx, v)?;
        }
        MasterStore::create(tx, &customer)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        for bom in &boms {
            MasterStore::create(tx, bom)?;
        }
        Ok(())
    })?;

    let policy = build_ledger_policy_for_items(company, &items);
    let initial_receipts = [
        ("SP-ENC-01", "40", "14.25", "LOT-ENC-2601", "PO-INIT-ENC"),
        ("SP-PCBA-01", "18", "28.50", "LOT-PCBA-2601", "PO-INIT-PCBA"),
        ("SP-CLAMP-01", "45", "9.75", "LOT-CLAMP-2601", "PO-INIT-CLAMP"),
        ("SP-UNIT-01", "12", "64.00", "LOT-UNIT-2601", "PO-INIT-UNIT"),
        ("SP-WP-BLANK", "12", "10.00", "LOT-WP-2601", "PO-INIT-WP"),
    ];
    for (part, qty, cost, lot, po_ref) in initial_receipts {
        let mut mv = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.clone(),
            sloc.clone(),
            PartId::new(part),
            Qty::new(dec(qty), Unit::Ea),
            dec(cost),
            receipt_date,
            po_ref,
        );
        mv.lot_id = Some(LotId::new(lot));
        LedgerService::post_movement(db.as_ref(), actor, &policy, mv)?;
    }

    let ws = open_books_workspace(tenant_dir, db, company)?;
    record_opening_balances(
        &ws,
        OpeningBalanceRequest {
            entry_id: "SP-OPEN-01".to_string(),
            date: open_date,
            memo: "Opening operating cash, tooling & paid-in capital".to_string(),
            lines: vec![
                OpeningBalanceLine {
                    account: "1100".to_string(),
                    amount: dec("68500.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "1500".to_string(),
                    amount: dec("24000.00"),
                    side: Some("debit".to_string()),
                },
                OpeningBalanceLine {
                    account: "3000".to_string(),
                    amount: dec("92500.00"),
                    side: Some("credit".to_string()),
                },
            ],
            sign_off: ActionSignOff::owner_confirmed(&actor.id),
        },
    )?;

    let ctx = VerificationContext::from_tenant_db(db, company)?;
    let mut bus = ProposalBus::replay(db.as_ref())?;
    let expected_delivery = (today + ChronoDuration::days(14)).to_string();
    let prop = bus.propose(
        db.as_ref(),
        actor,
        StageProposalRequest {
            id: Some("PROP-PO-PCBA-01".to_string()),
            area: WorkspaceArea::Operations,
            kind: "purchase_order".to_string(),
            company: company.clone(),
            plant: Some(plant.clone()),
            title: "Replenish LoRaWAN Mainboard (SP-PCBA-01) below reorder point".to_string(),
            summary: "On-hand stock (18 EA) is below the 30 EA reorder point at Austin Hardware Assembly Lab. Review and approve draft PO for 50 EA ($1,425.00) from Pacific PCBA Foundry LLC.".to_string(),
            source: ProposalSource::DeterministicAnalyzer,
            required_roles: vec![Role::Buyer, Role::Admin],
            payload: json!({
                "vendor_id": "V-CIRCUIT",
                "vendor_name": "Pacific PCBA Foundry LLC",
                "plant": plant.as_str(),
                "date": today.to_string(),
                "expected_delivery": expected_delivery,
                "currency": "USD",
                "notes": "Triggered by VB reorder-point threshold (18 EA on hand < 30 EA minimum).",
                "lines": [
                    {
                        "part_id": "SP-PCBA-01",
                        "description": "LoRaWAN Mainboard Rev B",
                        "quantity": "50",
                        "unit_cost_6dp": "28.500000",
                        "unit": "ea",
                        "expected_delivery": expected_delivery,
                        "target_storage_location": "WH-MAIN",
                    }
                ]
            }),
            tenant_slug: Some(slug.to_string()),
        },
        &ctx,
    )?;

    Ok((
        json!({
            "items": items.len(),
            "boms": boms.len(),
            "initial_receipts": initial_receipts.len(),
            "pending_proposal_id": prop.id,
            "cad_file_id": cad_file.file_id,
        }),
        vec![cad_file],
    ))
}

#[cfg(test)]
#[test]
fn ranch_monitor_is_available_offline_from_the_installed_sample() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(tmp.path().join("workspace.sqlite")).unwrap());
    let spec = crate::resolve_sample_spec("hardware_d2c").unwrap();
    let seeded = crate::seed_sample_workspace_db(
        spec,
        spec.default_slug,
        tmp.path(),
        &db,
        spec.default_legal_name,
        "owner",
        "Sam Rivera",
        None,
    )
    .unwrap();
    let file = &seeded["files"][0];
    assert_eq!(file["linked_entity_id"], "SP-UNIT-01");
    assert_eq!(file["filename"], "ranch-monitor.mesh");
    let blob = tmp
        .path()
        .join("files")
        .join(file["sha256"].as_str().unwrap());
    assert_eq!(
        std::fs::read(blob).unwrap(),
        include_bytes!("../../../examples/ranch-monitor/cad/ranch-monitor.mesh").as_slice()
    );
}
