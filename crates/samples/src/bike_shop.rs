use std::sync::Arc;

use bomcad_erp_core::{Actor, CompanyCode, PartId, PlantId, Qty, StorageLocation, Unit};
use bomcad_ledger::{LedgerService, MovementRequest};
use bomcad_master::{ItemKind, ItemRecord, MasterStore, PlantRecord};
use bomcad_platform_db::TenantDb;
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::helpers::{SeededTenantFile, build_ledger_policy_for_items, dec, recent_ytd_date};
use crate::{SampleError, SampleResult};

#[derive(Deserialize)]
struct Product {
    sku: String,
    name: String,
    location: String,
    quantity: String,
    cost: String,
    price: String,
}

pub(crate) fn seed(
    db: &Arc<TenantDb>,
    company: &CompanyCode,
    actor: &Actor,
    today: NaiveDate,
) -> SampleResult<(Value, Vec<SeededTenantFile>)> {
    let plant = PlantRecord {
        plant_id: PlantId::new("US01-01"),
        company: company.clone(),
        name: "Bike shop".into(),
        address: Default::default(),
        country_iso2: "US".into(),
        timezone: "America/Chicago".into(),
        calendar_code: "STD".into(),
    };
    let goods: Vec<Product> = serde_json::from_str(include_str!("bike_shop.json"))
        .map_err(|err| SampleError::Validation(err.to_string()))?;
    let items: Vec<_> = goods
        .iter()
        .map(|product| ItemRecord {
            id: PartId::new(product.sku.as_str()),
            sku: product.sku.clone(),
            company: company.clone(),
            name: product.name.clone(),
            description: String::new(),
            kind: ItemKind::Purchased,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: dec(&product.cost),
            default_sell_price: dec(&product.price),
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: Some("fifo".into()),
            plant_mrp: Default::default(),
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        })
        .collect();
    db.with_writer_tx(|tx| {
        MasterStore::create(tx, &plant)?;
        for item in &items {
            MasterStore::create(tx, item)?;
        }
        Ok(())
    })?;
    let policy = build_ledger_policy_for_items(company, &items);
    for (product, item) in goods.iter().zip(&items) {
        let receipt = MovementRequest::goods_receipt_po(
            company.clone(),
            plant.plant_id.clone(),
            StorageLocation::new(product.location.as_str()),
            item.id.clone(),
            Qty::new(dec(&product.quantity), Unit::Ea),
            item.standard_unit_cost_6dp,
            recent_ytd_date(today, 2),
            format!("PO-{}", item.sku),
        );
        LedgerService::post_movement(db.as_ref(), actor, &policy, receipt)?;
    }
    Ok((
        json!({ "items": items.len(), "initial_receipts": items.len() }),
        vec![],
    ))
}

#[test]
fn shop_opens_with_purchased_stock() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(TenantDb::open(dir.path().join("workspace.sqlite")).unwrap());
    let spec = crate::resolve_sample_spec("smb_general").unwrap();
    let shop = crate::seed_sample_workspace_db(
        spec,
        spec.default_slug,
        dir.path(),
        &db,
        spec.default_legal_name,
        "owner",
        "Jo",
        None,
    )
    .unwrap();
    assert_eq!(shop["slug"], "willow-spoke");
    assert_eq!(shop["company_code"], "US01");
    assert_eq!(shop["seeded"]["initial_receipts"], 7);
}
