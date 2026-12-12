//! SAP S/4HANA OData v4 Bridge, `$metadata` EDMX v4.0 generator, real recursive-descent
//! OData v4 query parser (`$filter`, `$top`, `$skip`, `$orderby`, `$select`, `$count`, `$expand`),
//! and mountable live Axum router ([`odata_router`]).
//!
//! Exposed S/4HANA-compatible OData v4 endpoints:
//! - `GET  /sap/opu/odata4/bomcad/$metadata`
//! - `GET  /sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product` (+ `A_Product('MATNR')`)
//! - `GET  /sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM` (+ `MaterialBOM('STLNR')`)
//! - `GET  /sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder` (+ `POST`, + `A_SalesOrder('VBELN')`)
//! - `GET  /sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder` (+ `PurchaseOrder('EBELN')`)
//! - `GET  /sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader` (+ `A_MaterialDocumentHeader('MBLNR')`)

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

use bomcad_erp_core::Currency;
use bomcad_procure::PurchaseOrder;
use bomcad_sales::SalesOrder;
use bomcad_sap_bridge::S4Extract;

use crate::error::{WireError, WireResult};

pub const ODATA_BASE_PATH: &str = "/sap/opu/odata4/bomcad";
pub const ODATA_VERSION_HEADER: &str = "OData-Version";
pub const ODATA_VERSION_VALUE: &str = "4.0";

// ============================================================================
// S/4HANA OData v4 Entity Types (All 5 Core Services + Navigation Children)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductPlantEntity {
    #[serde(rename = "Product")]
    pub product: String,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "MRPType")]
    pub mrp_type: String,
    #[serde(rename = "PlannedDeliveryDurationInDays")]
    pub planned_delivery_days: u32,
    #[serde(rename = "SafetyStockQuantity", with = "rust_decimal::serde::str")]
    pub safety_stock_qty: Decimal,
    #[serde(rename = "ProcurementType")]
    pub procurement_type: String,
    #[serde(rename = "SpecialProcurementType")]
    pub special_procurement_type: String,
    #[serde(rename = "IsPhantom")]
    pub is_phantom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductEntity {
    #[serde(rename = "Product")]
    pub product: String,
    #[serde(rename = "ProductType")]
    pub product_type: String,
    #[serde(rename = "BaseUnit")]
    pub base_unit: String,
    #[serde(rename = "ProductDescription")]
    pub product_description: String,
    #[serde(rename = "GrossWeight", with = "rust_decimal::serde::str")]
    pub gross_weight: Decimal,
    #[serde(rename = "WeightUnit")]
    pub weight_unit: String,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "MRPType")]
    pub mrp_type: String,
    #[serde(rename = "PlannedDeliveryDurationInDays")]
    pub planned_delivery_days: u32,
    #[serde(rename = "SafetyStockQuantity", with = "rust_decimal::serde::str")]
    pub safety_stock_qty: Decimal,
    #[serde(rename = "IsPhantom")]
    pub is_phantom: bool,
    #[serde(rename = "to_Plant", default)]
    pub to_plant: Vec<ProductPlantEntity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialBomItemEntity {
    #[serde(rename = "BillOfMaterial")]
    pub bill_of_material: String,
    #[serde(rename = "BillOfMaterialItemNodeNumber")]
    pub item_node_number: String,
    #[serde(rename = "BillOfMaterialItemNumber")]
    pub item_number: String,
    #[serde(rename = "BillOfMaterialComponent")]
    pub component: String,
    #[serde(rename = "BillOfMaterialItemQuantity", with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(rename = "BillOfMaterialItemUnit")]
    pub unit: String,
    #[serde(rename = "IsPhantomItem")]
    pub is_phantom_item: bool,
    #[serde(rename = "ValidityStartDate", default, skip_serializing_if = "Option::is_none")]
    pub validity_start_date: Option<NaiveDate>,
    #[serde(rename = "ValidityEndDate", default, skip_serializing_if = "Option::is_none")]
    pub validity_end_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialBomEntity {
    #[serde(rename = "BillOfMaterial")]
    pub bill_of_material: String,
    #[serde(rename = "Material")]
    pub material: String,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "BillOfMaterialVariantUsage")]
    pub bom_usage: String,
    #[serde(rename = "BillOfMaterialVariant")]
    pub bom_variant: String,
    #[serde(rename = "BOMHeaderQuantityInBaseUnit", with = "rust_decimal::serde::str")]
    pub header_base_qty: Decimal,
    #[serde(rename = "BOMHeaderBaseUnit")]
    pub header_base_unit: String,
    #[serde(rename = "ValidityStartDate", default, skip_serializing_if = "Option::is_none")]
    pub validity_start_date: Option<NaiveDate>,
    #[serde(rename = "ValidityEndDate", default, skip_serializing_if = "Option::is_none")]
    pub validity_end_date: Option<NaiveDate>,
    #[serde(rename = "to_BillOfMaterialItem", default)]
    pub to_bill_of_material_item: Vec<MaterialBomItemEntity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderItemEntity {
    #[serde(rename = "SalesOrder")]
    pub sales_order: String,
    #[serde(rename = "SalesOrderItem")]
    pub sales_order_item: String,
    #[serde(rename = "Material")]
    pub material: String,
    #[serde(rename = "SalesOrderItemText")]
    pub item_text: String,
    #[serde(rename = "RequestedQuantity", with = "rust_decimal::serde::str")]
    pub requested_quantity: Decimal,
    #[serde(rename = "RequestedQuantityUnit")]
    pub requested_quantity_unit: String,
    #[serde(rename = "NetAmount", with = "rust_decimal::serde::str")]
    pub net_amount: Decimal,
    #[serde(rename = "ProductionPlant")]
    pub production_plant: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderEntity {
    #[serde(rename = "SalesOrder")]
    pub sales_order: String,
    #[serde(rename = "SalesOrderType")]
    pub sales_order_type: String,
    #[serde(rename = "SalesOrganization")]
    pub sales_organization: String,
    #[serde(rename = "SoldToParty")]
    pub sold_to_party: String,
    #[serde(rename = "PurchaseOrderByCustomer")]
    pub purchase_order_by_customer: String,
    #[serde(rename = "TransactionCurrency")]
    pub transaction_currency: String,
    #[serde(rename = "TotalNetAmount", with = "rust_decimal::serde::str")]
    pub total_net_amount: Decimal,
    #[serde(rename = "SalesOrderDate", default, skip_serializing_if = "Option::is_none")]
    pub sales_order_date: Option<NaiveDate>,
    #[serde(rename = "RequestedDeliveryDate", default, skip_serializing_if = "Option::is_none")]
    pub requested_delivery_date: Option<NaiveDate>,
    #[serde(rename = "OverallSDProcessStatus")]
    pub overall_status: String,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "to_Item", default)]
    pub to_item: Vec<SalesOrderItemEntity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrderItemEntity {
    #[serde(rename = "PurchaseOrder")]
    pub purchase_order: String,
    #[serde(rename = "PurchaseOrderItem")]
    pub purchase_order_item: String,
    #[serde(rename = "Material")]
    pub material: String,
    #[serde(rename = "PurchaseOrderItemText")]
    pub item_text: String,
    #[serde(rename = "OrderQuantity", with = "rust_decimal::serde::str")]
    pub order_quantity: Decimal,
    #[serde(rename = "PurchaseOrderQuantityUnit")]
    pub quantity_unit: String,
    #[serde(rename = "NetPriceAmount", with = "rust_decimal::serde::str")]
    pub net_price_amount: Decimal,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "AccountAssignmentCategory")]
    pub account_assignment_category: String,
    #[serde(rename = "WBSElement")]
    pub wbs_element: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrderEntity {
    #[serde(rename = "PurchaseOrder")]
    pub purchase_order: String,
    #[serde(rename = "CompanyCode")]
    pub company_code: String,
    #[serde(rename = "PurchaseOrderType")]
    pub purchase_order_type: String,
    #[serde(rename = "Supplier")]
    pub supplier: String,
    #[serde(rename = "DocumentCurrency")]
    pub document_currency: String,
    #[serde(rename = "PurchaseOrderDate", default, skip_serializing_if = "Option::is_none")]
    pub purchase_order_date: Option<NaiveDate>,
    #[serde(rename = "TotalNetAmount", with = "rust_decimal::serde::str")]
    pub total_net_amount: Decimal,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "PurchasingProcessingStatus")]
    pub status: String,
    #[serde(rename = "to_PurchaseOrderItem", default)]
    pub to_purchase_order_item: Vec<PurchaseOrderItemEntity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialDocumentItemEntity {
    #[serde(rename = "MaterialDocument")]
    pub material_document: String,
    #[serde(rename = "MaterialDocumentItem")]
    pub material_document_item: String,
    #[serde(rename = "GoodsMovementType")]
    pub goods_movement_type: String,
    #[serde(rename = "Material")]
    pub material: String,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "StorageLocation")]
    pub storage_location: String,
    #[serde(rename = "QuantityInEntryUnit", with = "rust_decimal::serde::str")]
    pub quantity_in_entry_unit: Decimal,
    #[serde(rename = "EntryUnit")]
    pub entry_unit: String,
    #[serde(rename = "TotalGoodsMvtAmtInCCCrcy", with = "rust_decimal::serde::str")]
    pub amount_in_company_currency: Decimal,
    #[serde(rename = "CompanyCodeCurrency")]
    pub company_code_currency: String,
    #[serde(rename = "DebitCreditCode")]
    pub debit_credit_code: String,
    #[serde(rename = "PurchaseOrder")]
    pub purchase_order: String,
    #[serde(rename = "ManufacturingOrder")]
    pub manufacturing_order: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialDocumentHeaderEntity {
    #[serde(rename = "MaterialDocument")]
    pub material_document: String,
    #[serde(rename = "MaterialDocumentYear")]
    pub material_document_year: String,
    #[serde(rename = "PostingDate")]
    pub posting_date: NaiveDate,
    #[serde(rename = "DocumentDate")]
    pub document_date: NaiveDate,
    #[serde(rename = "GoodsMovementCode")]
    pub goods_movement_code: String,
    #[serde(rename = "ReferenceDocument")]
    pub reference_document: String,
    #[serde(rename = "Plant")]
    pub plant: String,
    #[serde(rename = "to_MaterialDocumentItem", default)]
    pub to_material_document_item: Vec<MaterialDocumentItemEntity>,
}

/// Request body accepted by `POST /sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder`.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateSalesOrderItemRequest {
    #[serde(rename = "SalesOrderItem", default)]
    pub sales_order_item: Option<String>,
    #[serde(rename = "Material")]
    pub material: String,
    #[serde(rename = "SalesOrderItemText", default)]
    pub item_text: String,
    #[serde(rename = "RequestedQuantity", deserialize_with = "de_decimal_flex")]
    pub requested_quantity: Decimal,
    #[serde(rename = "RequestedQuantityUnit", default = "default_ea")]
    pub requested_quantity_unit: String,
    #[serde(rename = "NetAmount", default, deserialize_with = "de_opt_decimal_flex")]
    pub net_amount: Option<Decimal>,
    #[serde(rename = "UnitPrice", default, deserialize_with = "de_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(rename = "ProductionPlant", default)]
    pub production_plant: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateSalesOrderRequest {
    #[serde(rename = "SalesOrder", default)]
    pub sales_order: Option<String>,
    #[serde(rename = "SalesOrderType", default = "default_or")]
    pub sales_order_type: String,
    #[serde(rename = "SalesOrganization")]
    pub sales_organization: String,
    #[serde(rename = "SoldToParty")]
    pub sold_to_party: String,
    #[serde(rename = "PurchaseOrderByCustomer", default)]
    pub purchase_order_by_customer: String,
    #[serde(rename = "TransactionCurrency", default = "default_usd")]
    pub transaction_currency: String,
    #[serde(rename = "TotalNetAmount", default, deserialize_with = "de_opt_decimal_flex")]
    pub total_net_amount: Option<Decimal>,
    #[serde(rename = "SalesOrderDate", default)]
    pub sales_order_date: Option<NaiveDate>,
    #[serde(rename = "RequestedDeliveryDate", default)]
    pub requested_delivery_date: Option<NaiveDate>,
    #[serde(rename = "Plant", default)]
    pub plant: String,
    #[serde(rename = "to_Item", default)]
    pub to_item: Vec<CreateSalesOrderItemRequest>,
}

fn round_money_scale(v: Decimal, dp: u32) -> Decimal {
    let mut r = v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    r.rescale(dp);
    r
}

fn default_ea() -> String {
    "EA".to_string()
}
fn default_or() -> String {
    "OR".to_string()
}
fn default_usd() -> String {
    "USD".to_string()
}

fn de_decimal_flex<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    let v = Value::deserialize(deserializer)?;
    value_to_decimal(&v)
        .ok_or_else(|| serde::de::Error::custom(format!("expected decimal number or string, got {v}")))
}

fn de_opt_decimal_flex<'de, D>(deserializer: D) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    match opt {
        None | Some(Value::Null) => Ok(None),
        Some(v) => value_to_decimal(&v)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom(format!("expected decimal, got {v}"))),
    }
}

// ============================================================================
// Thread-Safe In-Memory S/4HANA OData v4 Dataset
// ============================================================================

/// Live thread-safe dataset backing [`odata_router`].
///
/// Can be hydrated directly from [`bomcad_sap_bridge::S4Extract`] or live BOMCAD aggregates
/// ([`PurchaseOrder`], [`SalesOrder`]) and mutated by `POST A_SalesOrder`.
#[derive(Debug, Default)]
pub struct ODataDataset {
    products: RwLock<Vec<ProductEntity>>,
    boms: RwLock<Vec<MaterialBomEntity>>,
    sales_orders: RwLock<Vec<SalesOrderEntity>>,
    purchase_orders: RwLock<Vec<PurchaseOrderEntity>>,
    material_documents: RwLock<Vec<MaterialDocumentHeaderEntity>>,
    next_so_seq: RwLock<u64>,
}

impl ODataDataset {
    pub fn new() -> Self {
        Self {
            next_so_seq: RwLock::new(100_000),
            ..Default::default()
        }
    }

    /// Hydrates all 5 S/4HANA OData v4 entity sets directly from an [`S4Extract`].
    pub fn from_s4_extract(extract: &S4Extract) -> Self {
        let ds = Self::new();

        // 1. A_Product (MARA + MARC)
        let mut marc_by_mat: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for c in &extract.marc {
            marc_by_mat.entry(c.matnr.as_str()).or_default().push(c);
        }
        let products: Vec<ProductEntity> = extract
            .mara
            .iter()
            .map(|m| {
                let plants: Vec<ProductPlantEntity> = marc_by_mat
                    .get(m.matnr.as_str())
                    .map(|rows| {
                        rows.iter()
                            .map(|c| ProductPlantEntity {
                                product: m.matnr.clone(),
                                plant: c.werks.clone(),
                                mrp_type: c.dismm.clone(),
                                planned_delivery_days: c.plifz,
                                safety_stock_qty: c.eisbe,
                                procurement_type: c.beskz.clone(),
                                special_procurement_type: c.sobsl.clone(),
                                is_phantom: c.is_phantom(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let primary = plants.first();
                ProductEntity {
                    product: m.matnr.clone(),
                    product_type: m.mtart.clone(),
                    base_unit: m.meins.clone(),
                    product_description: m.maktx.clone(),
                    gross_weight: m.brgew,
                    weight_unit: if m.gewei.is_empty() {
                        "KG".to_string()
                    } else {
                        m.gewei.clone()
                    },
                    plant: primary.map(|p| p.plant.clone()).unwrap_or_default(),
                    mrp_type: primary.map(|p| p.mrp_type.clone()).unwrap_or_default(),
                    planned_delivery_days: primary.map(|p| p.planned_delivery_days).unwrap_or(0),
                    safety_stock_qty: primary.map(|p| p.safety_stock_qty).unwrap_or(Decimal::ZERO),
                    is_phantom: plants.iter().any(|p| p.is_phantom),
                    to_plant: plants,
                }
            })
            .collect();
        *ds.products.write().expect("lock") = products;

        // 2. MaterialBOM (STKO + STPO)
        let mut stpo_by_bom: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for p in &extract.stpo {
            stpo_by_bom.entry(p.stlnr.as_str()).or_default().push(p);
        }
        let boms: Vec<MaterialBomEntity> = extract
            .stko
            .iter()
            .map(|h| {
                let items = stpo_by_bom
                    .get(h.stlnr.as_str())
                    .map(|rows| {
                        rows.iter()
                            .enumerate()
                            .map(|(i, p)| MaterialBomItemEntity {
                                bill_of_material: h.stlnr.clone(),
                                item_node_number: format!("{:08}", i + 1),
                                item_number: if p.posnr.is_empty() {
                                    format!("{:04}", (i + 1) * 10)
                                } else {
                                    p.posnr.clone()
                                },
                                component: p.idnrk.clone(),
                                quantity: p.menge,
                                unit: p.meins.clone(),
                                is_phantom_item: p.is_phantom(),
                                validity_start_date: p.datuv,
                                validity_end_date: p.datub,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                MaterialBomEntity {
                    bill_of_material: h.stlnr.clone(),
                    material: h.matnr.clone(),
                    plant: h.werks.clone(),
                    bom_usage: if h.stlan.is_empty() {
                        "1".to_string()
                    } else {
                        h.stlan.clone()
                    },
                    bom_variant: if h.stlal.is_empty() {
                        "01".to_string()
                    } else {
                        h.stlal.clone()
                    },
                    header_base_qty: h.bmeng,
                    header_base_unit: if h.bmein.is_empty() {
                        "EA".to_string()
                    } else {
                        h.bmein.clone()
                    },
                    validity_start_date: h.datuv,
                    validity_end_date: h.datub,
                    to_bill_of_material_item: items,
                }
            })
            .collect();
        *ds.boms.write().expect("lock") = boms;

        // 3. A_SalesOrder (VBAK + VBAP)
        let mut vbap_by_so: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for p in &extract.vbap {
            vbap_by_so.entry(p.vbeln.as_str()).or_default().push(p);
        }
        let sales_orders: Vec<SalesOrderEntity> = extract
            .vbak
            .iter()
            .map(|h| {
                let items: Vec<SalesOrderItemEntity> = vbap_by_so
                    .get(h.vbeln.as_str())
                    .map(|rows| {
                        rows.iter()
                            .map(|p| SalesOrderItemEntity {
                                sales_order: h.vbeln.clone(),
                                sales_order_item: p.posnr.clone(),
                                material: p.matnr.clone(),
                                item_text: p.matnr.clone(),
                                requested_quantity: p.kwmeng,
                                requested_quantity_unit: if p.vrkme.is_empty() {
                                    "EA".to_string()
                                } else {
                                    p.vrkme.clone()
                                },
                                net_amount: p.netwr,
                                production_plant: p.werks.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let total_net: Decimal = items.iter().map(|i| i.net_amount).sum();
                let plant = items
                    .first()
                    .map(|i| i.production_plant.clone())
                    .unwrap_or_default();
                SalesOrderEntity {
                    sales_order: h.vbeln.clone(),
                    sales_order_type: "OR".to_string(),
                    sales_organization: h.vkorg.clone(),
                    sold_to_party: h.kunnr.clone(),
                    purchase_order_by_customer: h.bstnk.clone(),
                    transaction_currency: h.waerk.clone(),
                    total_net_amount: total_net,
                    sales_order_date: h.audat,
                    requested_delivery_date: h.vdatu,
                    overall_status: "A".to_string(),
                    plant,
                    to_item: items,
                }
            })
            .collect();
        *ds.sales_orders.write().expect("lock") = sales_orders;

        // 4. PurchaseOrder (EKKO + EKPO)
        let mut ekpo_by_po: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for p in &extract.ekpo {
            ekpo_by_po.entry(p.ebeln.as_str()).or_default().push(p);
        }
        let purchase_orders: Vec<PurchaseOrderEntity> = extract
            .ekko
            .iter()
            .map(|h| {
                let items: Vec<PurchaseOrderItemEntity> = ekpo_by_po
                    .get(h.ebeln.as_str())
                    .map(|rows| {
                        rows.iter()
                            .map(|p| PurchaseOrderItemEntity {
                                purchase_order: h.ebeln.clone(),
                                purchase_order_item: p.ebelp.clone(),
                                material: p.matnr.clone(),
                                item_text: p.matnr.clone(),
                                order_quantity: p.menge,
                                quantity_unit: if p.meins.is_empty() {
                                    "EA".to_string()
                                } else {
                                    p.meins.clone()
                                },
                                net_price_amount: p.netpr,
                                plant: p.werks.clone(),
                                account_assignment_category: p.knttp.clone(),
                                wbs_element: p.ps_psp_pnr.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let total_net: Decimal = items
                    .iter()
                    .map(|i| (i.order_quantity * i.net_price_amount).round_dp(2))
                    .sum();
                let plant = items.first().map(|i| i.plant.clone()).unwrap_or_default();
                PurchaseOrderEntity {
                    purchase_order: h.ebeln.clone(),
                    company_code: h.bukrs.clone(),
                    purchase_order_type: "NB".to_string(),
                    supplier: h.lifnr.clone(),
                    document_currency: h.waers.clone(),
                    purchase_order_date: h.bedat,
                    total_net_amount: total_net,
                    plant,
                    status: "05".to_string(),
                    to_purchase_order_item: items,
                }
            })
            .collect();
        *ds.purchase_orders.write().expect("lock") = purchase_orders;

        // 5. A_MaterialDocumentHeader (MB51 grouped by MBLNR)
        let mut mb51_by_doc: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for m in &extract.mb51 {
            mb51_by_doc.entry(m.mblnr.as_str()).or_default().push(m);
        }
        let mat_docs: Vec<MaterialDocumentHeaderEntity> = mb51_by_doc
            .into_iter()
            .map(|(mblnr, rows)| {
                let first = rows[0];
                let items: Vec<MaterialDocumentItemEntity> = rows
                    .iter()
                    .enumerate()
                    .map(|(idx, r)| MaterialDocumentItemEntity {
                        material_document: mblnr.to_string(),
                        material_document_item: format!("{:04}", idx + 1),
                        goods_movement_type: r.bwart.clone(),
                        material: r.matnr.clone(),
                        plant: r.werks.clone(),
                        storage_location: r.lgort.clone(),
                        quantity_in_entry_unit: r.menge,
                        entry_unit: if r.meins.is_empty() {
                            "EA".to_string()
                        } else {
                            r.meins.clone()
                        },
                        amount_in_company_currency: r.dmbtr,
                        company_code_currency: r.waers.clone(),
                        debit_credit_code: if r.shkzg.is_empty() {
                            if r.direction_sign() < 0 {
                                "H".to_string()
                            } else {
                                "S".to_string()
                            }
                        } else {
                            r.shkzg.clone()
                        },
                        purchase_order: r.ebeln.clone(),
                        manufacturing_order: r.aufnr.clone(),
                    })
                    .collect();
                let gm_code = match first.bwart.trim() {
                    "101" | "102" => "01",
                    "261" | "262" | "201" => "03",
                    "301" | "311" => "04",
                    "601" | "602" => "06",
                    _ => "05",
                };
                let reference_doc = if !first.ebeln.is_empty() {
                    first.ebeln.clone()
                } else {
                    first.aufnr.clone()
                };
                MaterialDocumentHeaderEntity {
                    material_document: mblnr.to_string(),
                    material_document_year: first.budat.format("%Y").to_string(),
                    posting_date: first.budat,
                    document_date: first.budat,
                    goods_movement_code: gm_code.to_string(),
                    reference_document: reference_doc,
                    plant: first.werks.clone(),
                    to_material_document_item: items,
                }
            })
            .collect();
        *ds.material_documents.write().expect("lock") = mat_docs;

        ds
    }

    pub fn add_product(&self, entity: ProductEntity) {
        self.products.write().expect("lock").push(entity);
    }

    pub fn add_bom(&self, entity: MaterialBomEntity) {
        self.boms.write().expect("lock").push(entity);
    }

    pub fn add_sales_order(&self, entity: SalesOrderEntity) {
        self.sales_orders.write().expect("lock").push(entity);
    }

    pub fn add_purchase_order(&self, entity: PurchaseOrderEntity) {
        self.purchase_orders.write().expect("lock").push(entity);
    }

    pub fn add_material_document(&self, entity: MaterialDocumentHeaderEntity) {
        self.material_documents.write().expect("lock").push(entity);
    }

    /// Inserts a live BOMCAD [`PurchaseOrder`] into the `PurchaseOrder` OData v4 entity set.
    pub fn insert_bomcad_purchase_order(&self, po: &PurchaseOrder) {
        let items: Vec<PurchaseOrderItemEntity> = po
            .lines
            .iter()
            .map(|l| PurchaseOrderItemEntity {
                purchase_order: po.id.clone(),
                purchase_order_item: format!("{:05}", l.line_no),
                material: l.part_id.as_str().to_string(),
                item_text: l.description.clone(),
                order_quantity: l.ordered_qty,
                quantity_unit: l.unit.un_cefact_code().to_string(),
                net_price_amount: l.unit_price,
                plant: po.plant.as_str().to_string(),
                account_assignment_category: if l.wbs_id.is_some() {
                    "Q".to_string()
                } else {
                    String::new()
                },
                wbs_element: l
                    .wbs_id
                    .as_ref()
                    .map(|w| w.as_str().to_string())
                    .unwrap_or_default(),
            })
            .collect();
        let total_net = po
            .total_ordered()
            .map(|m| m.amount)
            .unwrap_or(Decimal::ZERO);
        self.add_purchase_order(PurchaseOrderEntity {
            purchase_order: po.id.clone(),
            company_code: po.company.as_str().to_string(),
            purchase_order_type: "NB".to_string(),
            supplier: po.vendor_id.as_str().to_string(),
            document_currency: po.currency.as_str().to_string(),
            purchase_order_date: Some(po.created_at.date_naive()),
            total_net_amount: total_net,
            plant: po.plant.as_str().to_string(),
            status: format!("{:?}", po.status),
            to_purchase_order_item: items,
        });
    }

    /// Inserts a live BOMCAD [`SalesOrder`] into the `A_SalesOrder` OData v4 entity set.
    pub fn insert_bomcad_sales_order(&self, so: &SalesOrder) {
        let items: Vec<SalesOrderItemEntity> = so
            .lines
            .iter()
            .map(|l| SalesOrderItemEntity {
                sales_order: so.id.clone(),
                sales_order_item: format!("{:06}", l.line_no),
                material: l.part_id.as_str().to_string(),
                item_text: l.description.clone(),
                requested_quantity: l.ordered_qty,
                requested_quantity_unit: l.unit.un_cefact_code().to_string(),
                net_amount: l.line_total,
                production_plant: l
                    .source_plant
                    .as_ref()
                    .unwrap_or(&so.plant)
                    .as_str()
                    .to_string(),
            })
            .collect();
        self.add_sales_order(SalesOrderEntity {
            sales_order: so.id.clone(),
            sales_order_type: "OR".to_string(),
            sales_organization: so.company.as_str().to_string(),
            sold_to_party: so.customer_id.as_str().to_string(),
            purchase_order_by_customer: so.customer_po.clone().unwrap_or_default(),
            transaction_currency: so.currency.as_str().to_string(),
            total_net_amount: so.subtotal,
            sales_order_date: Some(so.order_date),
            requested_delivery_date: Some(so.requested_delivery_date),
            overall_status: format!("{:?}", so.status),
            plant: so.plant.as_str().to_string(),
            to_item: items,
        });
    }

    pub fn sales_order_count(&self) -> usize {
        self.sales_orders.read().expect("lock").len()
    }

    fn create_sales_order(&self, req: CreateSalesOrderRequest) -> WireResult<SalesOrderEntity> {
        if req.sales_organization.trim().is_empty() {
            return Err(WireError::ODataValidation(
                "SalesOrganization is required".into(),
            ));
        }
        if req.sold_to_party.trim().is_empty() {
            return Err(WireError::ODataValidation(
                "SoldToParty is required".into(),
            ));
        }
        let currency = Currency::new(&req.transaction_currency)?;
        let dp = currency.minor_units();

        let mut orders = self.sales_orders.write().expect("lock");
        let so_id = match req.sales_order.filter(|s| !s.trim().is_empty()) {
            Some(explicit) => {
                if orders.iter().any(|o| o.sales_order == explicit) {
                    return Err(WireError::ODataValidation(format!(
                        "SalesOrder '{explicit}' already exists"
                    )));
                }
                explicit
            }
            None => {
                let mut seq = self.next_so_seq.write().expect("lock");
                *seq += 1;
                format!("SO-{}", *seq)
            }
        };

        let mut items = Vec::with_capacity(req.to_item.len());
        let mut computed_total = Decimal::ZERO;
        for (idx, it) in req.to_item.into_iter().enumerate() {
            if it.material.trim().is_empty() {
                return Err(WireError::ODataValidation(format!(
                    "to_Item[{idx}].Material cannot be empty"
                )));
            }
            if it.requested_quantity <= Decimal::ZERO {
                return Err(WireError::ODataValidation(format!(
                    "to_Item[{idx}].RequestedQuantity must be positive"
                )));
            }
            let net_amount = match (it.net_amount, it.unit_price) {
                (Some(n), _) => round_money_scale(n, dp),
                (None, Some(u)) => round_money_scale(it.requested_quantity * u, dp),
                (None, None) => round_money_scale(Decimal::ZERO, dp),
            };
            computed_total += net_amount;
            let plant = if it.production_plant.is_empty() {
                req.plant.clone()
            } else {
                it.production_plant
            };
            items.push(SalesOrderItemEntity {
                sales_order: so_id.clone(),
                sales_order_item: it
                    .sales_order_item
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("{:06}", (idx + 1) * 10)),
                material: it.material,
                item_text: it.item_text,
                requested_quantity: it.requested_quantity,
                requested_quantity_unit: it.requested_quantity_unit,
                net_amount,
                production_plant: plant,
            });
        }

        let total_net_amount = req
            .total_net_amount
            .map(|t| round_money_scale(t, dp))
            .unwrap_or_else(|| round_money_scale(computed_total, dp));
        let plant = if !req.plant.is_empty() {
            req.plant
        } else {
            items
                .first()
                .map(|i| i.production_plant.clone())
                .unwrap_or_default()
        };

        let created = SalesOrderEntity {
            sales_order: so_id,
            sales_order_type: req.sales_order_type,
            sales_organization: req.sales_organization,
            sold_to_party: req.sold_to_party,
            purchase_order_by_customer: req.purchase_order_by_customer,
            transaction_currency: currency.as_str().to_string(),
            total_net_amount,
            sales_order_date: req.sales_order_date,
            requested_delivery_date: req.requested_delivery_date,
            overall_status: "A".to_string(),
            plant,
            to_item: items,
        };
        orders.push(created.clone());
        Ok(created)
    }
}

// ============================================================================
// OData v4 $metadata EDMX 4.0 XML Generator
// ============================================================================

/// Generates genuine OData v4 EDMX XML (`<edmx:Edmx Version="4.0">`) declaring all 5 S/4HANA
/// entity sets (`A_Product`, `MaterialBOM`, `A_SalesOrder`, `PurchaseOrder`,
/// `A_MaterialDocumentHeader`) and their navigation properties.
pub fn metadata_xml() -> String {
    r#"<?xml version="1.0" encoding="UTF-8"?>
<edmx:Edmx Version="4.0" xmlns:edmx="http://docs.oasis-open.org/odata/ns/edmx">
  <edmx:DataServices>
    <Schema Namespace="BOMCAD.S4" xmlns="http://docs.oasis-open.org/odata/ns/edm">
      <EntityType Name="A_ProductType">
        <Key>
          <PropertyRef Name="Product"/>
        </Key>
        <Property Name="Product" Type="Edm.String" Nullable="false"/>
        <Property Name="ProductType" Type="Edm.String" Nullable="false"/>
        <Property Name="BaseUnit" Type="Edm.String" Nullable="false"/>
        <Property Name="ProductDescription" Type="Edm.String"/>
        <Property Name="GrossWeight" Type="Edm.Decimal" Precision="13" Scale="3"/>
        <Property Name="WeightUnit" Type="Edm.String"/>
        <Property Name="Plant" Type="Edm.String"/>
        <Property Name="MRPType" Type="Edm.String"/>
        <Property Name="PlannedDeliveryDurationInDays" Type="Edm.Int32"/>
        <Property Name="SafetyStockQuantity" Type="Edm.Decimal" Precision="13" Scale="3"/>
        <Property Name="IsPhantom" Type="Edm.Boolean"/>
        <NavigationProperty Name="to_Plant" Type="Collection(BOMCAD.S4.A_ProductPlantType)"/>
      </EntityType>

      <EntityType Name="A_ProductPlantType">
        <Key>
          <PropertyRef Name="Product"/>
          <PropertyRef Name="Plant"/>
        </Key>
        <Property Name="Product" Type="Edm.String" Nullable="false"/>
        <Property Name="Plant" Type="Edm.String" Nullable="false"/>
        <Property Name="MRPType" Type="Edm.String"/>
        <Property Name="PlannedDeliveryDurationInDays" Type="Edm.Int32"/>
        <Property Name="SafetyStockQuantity" Type="Edm.Decimal" Precision="13" Scale="3"/>
        <Property Name="ProcurementType" Type="Edm.String"/>
        <Property Name="SpecialProcurementType" Type="Edm.String"/>
        <Property Name="IsPhantom" Type="Edm.Boolean"/>
      </EntityType>

      <EntityType Name="MaterialBOMType">
        <Key>
          <PropertyRef Name="BillOfMaterial"/>
        </Key>
        <Property Name="BillOfMaterial" Type="Edm.String" Nullable="false"/>
        <Property Name="Material" Type="Edm.String" Nullable="false"/>
        <Property Name="Plant" Type="Edm.String" Nullable="false"/>
        <Property Name="BillOfMaterialVariantUsage" Type="Edm.String"/>
        <Property Name="BillOfMaterialVariant" Type="Edm.String"/>
        <Property Name="BOMHeaderQuantityInBaseUnit" Type="Edm.Decimal" Precision="13" Scale="3"/>
        <Property Name="BOMHeaderBaseUnit" Type="Edm.String"/>
        <Property Name="ValidityStartDate" Type="Edm.Date"/>
        <Property Name="ValidityEndDate" Type="Edm.Date"/>
        <NavigationProperty Name="to_BillOfMaterialItem" Type="Collection(BOMCAD.S4.MaterialBOMItemType)"/>
      </EntityType>

      <EntityType Name="MaterialBOMItemType">
        <Key>
          <PropertyRef Name="BillOfMaterial"/>
          <PropertyRef Name="BillOfMaterialItemNodeNumber"/>
        </Key>
        <Property Name="BillOfMaterial" Type="Edm.String" Nullable="false"/>
        <Property Name="BillOfMaterialItemNodeNumber" Type="Edm.String" Nullable="false"/>
        <Property Name="BillOfMaterialItemNumber" Type="Edm.String"/>
        <Property Name="BillOfMaterialComponent" Type="Edm.String" Nullable="false"/>
        <Property Name="BillOfMaterialItemQuantity" Type="Edm.Decimal" Precision="13" Scale="3"/>
        <Property Name="BillOfMaterialItemUnit" Type="Edm.String"/>
        <Property Name="IsPhantomItem" Type="Edm.Boolean"/>
        <Property Name="ValidityStartDate" Type="Edm.Date"/>
        <Property Name="ValidityEndDate" Type="Edm.Date"/>
      </EntityType>

      <EntityType Name="A_SalesOrderType">
        <Key>
          <PropertyRef Name="SalesOrder"/>
        </Key>
        <Property Name="SalesOrder" Type="Edm.String" Nullable="false"/>
        <Property Name="SalesOrderType" Type="Edm.String" Nullable="false"/>
        <Property Name="SalesOrganization" Type="Edm.String" Nullable="false"/>
        <Property Name="SoldToParty" Type="Edm.String" Nullable="false"/>
        <Property Name="PurchaseOrderByCustomer" Type="Edm.String"/>
        <Property Name="TransactionCurrency" Type="Edm.String" Nullable="false"/>
        <Property Name="TotalNetAmount" Type="Edm.Decimal" Precision="16" Scale="2"/>
        <Property Name="SalesOrderDate" Type="Edm.Date"/>
        <Property Name="RequestedDeliveryDate" Type="Edm.Date"/>
        <Property Name="OverallSDProcessStatus" Type="Edm.String"/>
        <Property Name="Plant" Type="Edm.String"/>
        <NavigationProperty Name="to_Item" Type="Collection(BOMCAD.S4.A_SalesOrderItemType)"/>
      </EntityType>

      <EntityType Name="A_SalesOrderItemType">
        <Key>
          <PropertyRef Name="SalesOrder"/>
          <PropertyRef Name="SalesOrderItem"/>
        </Key>
        <Property Name="SalesOrder" Type="Edm.String" Nullable="false"/>
        <Property Name="SalesOrderItem" Type="Edm.String" Nullable="false"/>
        <Property Name="Material" Type="Edm.String" Nullable="false"/>
        <Property Name="SalesOrderItemText" Type="Edm.String"/>
        <Property Name="RequestedQuantity" Type="Edm.Decimal" Precision="15" Scale="3"/>
        <Property Name="RequestedQuantityUnit" Type="Edm.String"/>
        <Property Name="NetAmount" Type="Edm.Decimal" Precision="16" Scale="2"/>
        <Property Name="ProductionPlant" Type="Edm.String"/>
      </EntityType>

      <EntityType Name="PurchaseOrderType">
        <Key>
          <PropertyRef Name="PurchaseOrder"/>
        </Key>
        <Property Name="PurchaseOrder" Type="Edm.String" Nullable="false"/>
        <Property Name="CompanyCode" Type="Edm.String" Nullable="false"/>
        <Property Name="PurchaseOrderType" Type="Edm.String"/>
        <Property Name="Supplier" Type="Edm.String" Nullable="false"/>
        <Property Name="DocumentCurrency" Type="Edm.String" Nullable="false"/>
        <Property Name="PurchaseOrderDate" Type="Edm.Date"/>
        <Property Name="TotalNetAmount" Type="Edm.Decimal" Precision="16" Scale="2"/>
        <Property Name="Plant" Type="Edm.String"/>
        <Property Name="PurchasingProcessingStatus" Type="Edm.String"/>
        <NavigationProperty Name="to_PurchaseOrderItem" Type="Collection(BOMCAD.S4.PurchaseOrderItemType)"/>
      </EntityType>

      <EntityType Name="PurchaseOrderItemType">
        <Key>
          <PropertyRef Name="PurchaseOrder"/>
          <PropertyRef Name="PurchaseOrderItem"/>
        </Key>
        <Property Name="PurchaseOrder" Type="Edm.String" Nullable="false"/>
        <Property Name="PurchaseOrderItem" Type="Edm.String" Nullable="false"/>
        <Property Name="Material" Type="Edm.String" Nullable="false"/>
        <Property Name="PurchaseOrderItemText" Type="Edm.String"/>
        <Property Name="OrderQuantity" Type="Edm.Decimal" Precision="15" Scale="3"/>
        <Property Name="PurchaseOrderQuantityUnit" Type="Edm.String"/>
        <Property Name="NetPriceAmount" Type="Edm.Decimal" Precision="16" Scale="2"/>
        <Property Name="Plant" Type="Edm.String"/>
        <Property Name="AccountAssignmentCategory" Type="Edm.String"/>
        <Property Name="WBSElement" Type="Edm.String"/>
      </EntityType>

      <EntityType Name="A_MaterialDocumentHeaderType">
        <Key>
          <PropertyRef Name="MaterialDocument"/>
        </Key>
        <Property Name="MaterialDocument" Type="Edm.String" Nullable="false"/>
        <Property Name="MaterialDocumentYear" Type="Edm.String" Nullable="false"/>
        <Property Name="PostingDate" Type="Edm.Date" Nullable="false"/>
        <Property Name="DocumentDate" Type="Edm.Date" Nullable="false"/>
        <Property Name="GoodsMovementCode" Type="Edm.String"/>
        <Property Name="ReferenceDocument" Type="Edm.String"/>
        <Property Name="Plant" Type="Edm.String"/>
        <NavigationProperty Name="to_MaterialDocumentItem" Type="Collection(BOMCAD.S4.A_MaterialDocumentItemType)"/>
      </EntityType>

      <EntityType Name="A_MaterialDocumentItemType">
        <Key>
          <PropertyRef Name="MaterialDocument"/>
          <PropertyRef Name="MaterialDocumentItem"/>
        </Key>
        <Property Name="MaterialDocument" Type="Edm.String" Nullable="false"/>
        <Property Name="MaterialDocumentItem" Type="Edm.String" Nullable="false"/>
        <Property Name="GoodsMovementType" Type="Edm.String" Nullable="false"/>
        <Property Name="Material" Type="Edm.String" Nullable="false"/>
        <Property Name="Plant" Type="Edm.String" Nullable="false"/>
        <Property Name="StorageLocation" Type="Edm.String"/>
        <Property Name="QuantityInEntryUnit" Type="Edm.Decimal" Precision="15" Scale="3"/>
        <Property Name="EntryUnit" Type="Edm.String"/>
        <Property Name="TotalGoodsMvtAmtInCCCrcy" Type="Edm.Decimal" Precision="16" Scale="2"/>
        <Property Name="CompanyCodeCurrency" Type="Edm.String"/>
        <Property Name="DebitCreditCode" Type="Edm.String"/>
        <Property Name="PurchaseOrder" Type="Edm.String"/>
        <Property Name="ManufacturingOrder" Type="Edm.String"/>
      </EntityType>

      <EntityContainer Name="Container">
        <EntitySet Name="A_Product" EntityType="BOMCAD.S4.A_ProductType"/>
        <EntitySet Name="MaterialBOM" EntityType="BOMCAD.S4.MaterialBOMType"/>
        <EntitySet Name="A_SalesOrder" EntityType="BOMCAD.S4.A_SalesOrderType"/>
        <EntitySet Name="PurchaseOrder" EntityType="BOMCAD.S4.PurchaseOrderType"/>
        <EntitySet Name="A_MaterialDocumentHeader" EntityType="BOMCAD.S4.A_MaterialDocumentHeaderType"/>
      </EntityContainer>
    </Schema>
  </edmx:DataServices>
</edmx:Edmx>"#
        .to_string()
}

// ============================================================================
// OData v4 Query AST, Lexer, Recursive-Descent Parser, and Evaluator
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderByClause {
    pub field: String,
    pub direction: SortDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompareOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterLiteral {
    String(String),
    Number(Decimal),
    Bool(bool),
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterExpr {
    Compare {
        field: String,
        op: CompareOp,
        value: FilterLiteral,
    },
    Contains {
        field: String,
        needle: String,
    },
    StartsWith {
        field: String,
        prefix: String,
    },
    EndsWith {
        field: String,
        suffix: String,
    },
    And(Box<FilterExpr>, Box<FilterExpr>),
    Or(Box<FilterExpr>, Box<FilterExpr>),
    Not(Box<FilterExpr>),
}

/// Parsed OData v4 system query options (`$filter`, `$top`, `$skip`, `$orderby`, `$select`, `$count`, `$expand`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ODataQuery {
    pub filter: Option<FilterExpr>,
    pub top: Option<usize>,
    pub skip: Option<usize>,
    pub orderby: Vec<OrderByClause>,
    pub select: Vec<String>,
    pub count: bool,
    pub expand: Vec<String>,
}

impl ODataQuery {
    /// Parses a raw OData v4 query string (percent-encoded or plain, with or without leading `?`).
    pub fn parse(raw_query: &str) -> WireResult<Self> {
        let trimmed = raw_query.trim().strip_prefix('?').unwrap_or(raw_query.trim());
        let mut q = Self::default();
        if trimmed.is_empty() {
            return Ok(q);
        }

        for pair in trimmed.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
            let k = percent_decode(raw_k)?;
            let v = percent_decode(raw_v)?;
            match k.as_str() {
                "$filter" => {
                    if !v.trim().is_empty() {
                        q.filter = Some(parse_filter_expr(&v)?);
                    }
                }
                "$top" => {
                    let n: usize = v.trim().parse().map_err(|_| {
                        WireError::ODataQuery(format!(
                            "invalid $top value '{v}' (expected non-negative integer)"
                        ))
                    })?;
                    q.top = Some(n);
                }
                "$skip" => {
                    let n: usize = v.trim().parse().map_err(|_| {
                        WireError::ODataQuery(format!(
                            "invalid $skip value '{v}' (expected non-negative integer)"
                        ))
                    })?;
                    q.skip = Some(n);
                }
                "$orderby" => {
                    for part in v.split(',') {
                        let p = part.trim();
                        if p.is_empty() {
                            continue;
                        }
                        let mut words = p.split_whitespace();
                        let field = words.next().unwrap_or("").to_string();
                        if field.is_empty() {
                            return Err(WireError::ODataQuery("empty $orderby field".into()));
                        }
                        let direction = match words.next() {
                            None => SortDirection::Asc,
                            Some(dir) if dir.eq_ignore_ascii_case("asc") => SortDirection::Asc,
                            Some(dir) if dir.eq_ignore_ascii_case("desc") => SortDirection::Desc,
                            Some(other) => {
                                return Err(WireError::ODataQuery(format!(
                                    "invalid $orderby direction '{other}' (expected asc or desc)"
                                )));
                            }
                        };
                        if words.next().is_some() {
                            return Err(WireError::ODataQuery(format!(
                                "unexpected extra tokens in $orderby clause '{p}'"
                            )));
                        }
                        q.orderby.push(OrderByClause { field, direction });
                    }
                }
                "$select" => {
                    for part in v.split(',') {
                        let f = part.trim();
                        if !f.is_empty() {
                            q.select.push(f.to_string());
                        }
                    }
                }
                "$expand" => {
                    for part in v.split(',') {
                        let f = part.trim();
                        if !f.is_empty() {
                            q.expand.push(f.to_string());
                        }
                    }
                }
                "$count" => match v.trim().to_ascii_lowercase().as_str() {
                    "true" => q.count = true,
                    "false" => q.count = false,
                    other => {
                        return Err(WireError::ODataQuery(format!(
                            "invalid $count value '{other}' (expected true or false)"
                        )));
                    }
                },
                other if other.starts_with('$') => {
                    return Err(WireError::ODataQuery(format!(
                        "unsupported OData system query option '{other}'"
                    )));
                }
                _ => {
                    // Ignore non-system custom query parameters per OData v4 spec.
                }
            }
        }

        Ok(q)
    }

    /// Evaluates this query (`$filter`, `$orderby`, `$count`, `$skip`, `$top`, `$expand`, `$select`)
    /// over a collection of serializable entities and returns `(total_filtered_count, projected_json_values)`.
    pub fn apply<T: Serialize>(
        &self,
        items: &[T],
        nav_props: &[&str],
    ) -> WireResult<(usize, Vec<Value>)> {
        let mut rows: Vec<Value> = Vec::with_capacity(items.len());
        for item in items {
            let val = serde_json::to_value(item)?;
            if let Some(ref expr) = self.filter
                && !eval_filter(expr, &val)
            {
                continue;
            }
            rows.push(val);
        }

        if !self.orderby.is_empty() {
            rows.sort_by(|a, b| compare_by_clauses(a, b, &self.orderby));
        }

        let total_filtered = rows.len();

        let skipped = self.skip.unwrap_or(0);
        let iter = rows.into_iter().skip(skipped);
        let paged: Vec<Value> = match self.top {
            Some(limit) => iter.take(limit).collect(),
            None => iter.collect(),
        };

        let projected = paged
            .into_iter()
            .map(|v| project_entity(v, self, nav_props))
            .collect();

        Ok((total_filtered, projected))
    }
}

// ---- Filter Lexer & Recursive-Descent Parser ----

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    StringLit(String),
    NumberLit(Decimal),
    LParen,
    RParen,
    Comma,
}

fn tokenize_filter(input: &str) -> WireResult<Vec<Token>> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '\'' => {
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if i + 1 < chars.len() && chars[i + 1] == '\'' {
                            s.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        s.push(chars[i]);
                        i += 1;
                    }
                }
                if !closed {
                    return Err(WireError::ODataQuery(
                        "unterminated string literal in $filter".into(),
                    ));
                }
                tokens.push(Token::StringLit(s));
            }
            '-' | '0'..='9' => {
                let start = i;
                if chars[i] == '-' {
                    i += 1;
                }
                let mut saw_dot = false;
                while i < chars.len() {
                    if chars[i].is_ascii_digit() {
                        i += 1;
                    } else if chars[i] == '.' && !saw_dot {
                        saw_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let raw: String = chars[start..i].iter().collect();
                let d: Decimal = raw.parse().map_err(|_| {
                    WireError::ODataQuery(format!("invalid numeric literal '{raw}' in $filter"))
                })?;
                tokens.push(Token::NumberLit(d));
            }
            _ if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '/')
                {
                    i += 1;
                }
                let ident: String = chars[start..i].iter().collect();
                tokens.push(Token::Ident(ident));
            }
            other => {
                return Err(WireError::ODataQuery(format!(
                    "unexpected character '{other}' in $filter"
                )));
            }
        }
    }
    Ok(tokens)
}

struct FilterParser {
    tokens: Vec<Token>,
    pos: usize,
}

impl FilterParser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn peek_ident_eq(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Token::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }

    fn parse_or(&mut self) -> WireResult<FilterExpr> {
        let mut left = self.parse_and()?;
        while self.peek_ident_eq("or") {
            self.next();
            let right = self.parse_and()?;
            left = FilterExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> WireResult<FilterExpr> {
        let mut left = self.parse_not()?;
        while self.peek_ident_eq("and") {
            self.next();
            let right = self.parse_not()?;
            left = FilterExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> WireResult<FilterExpr> {
        if self.peek_ident_eq("not") {
            self.next();
            let inner = self.parse_not()?;
            Ok(FilterExpr::Not(Box::new(inner)))
        } else {
            self.parse_primary()
        }
    }

    fn parse_primary(&mut self) -> WireResult<FilterExpr> {
        match self.peek() {
            Some(Token::LParen) => {
                self.next();
                let expr = self.parse_or()?;
                match self.next() {
                    Some(Token::RParen) => Ok(expr),
                    _ => Err(WireError::ODataQuery(
                        "missing closing ')' in $filter".into(),
                    )),
                }
            }
            Some(Token::Ident(_)) => {
                let ident = match self.next() {
                    Some(Token::Ident(s)) => s,
                    _ => unreachable!(),
                };
                if matches!(self.peek(), Some(Token::LParen)) {
                    let func_expr = self.parse_func_call(&ident)?;
                    // Support optional `eq true` / `eq false` / `ne true` / `ne false` suffix.
                    if matches!(self.peek(), Some(Token::Ident(op)) if op.eq_ignore_ascii_case("eq") || op.eq_ignore_ascii_case("ne"))
                    {
                        let op_str = match self.next() {
                            Some(Token::Ident(s)) => s,
                            _ => unreachable!(),
                        };
                        let lit = self.parse_literal()?;
                        let expected_bool = match lit {
                            FilterLiteral::Bool(b) => b,
                            _ => {
                                return Err(WireError::ODataQuery(format!(
                                    "function '{ident}' can only be compared to boolean true/false"
                                )));
                            }
                        };
                        let invert = (op_str.eq_ignore_ascii_case("eq") && !expected_bool)
                            || (op_str.eq_ignore_ascii_case("ne") && expected_bool);
                        if invert {
                            Ok(FilterExpr::Not(Box::new(func_expr)))
                        } else {
                            Ok(func_expr)
                        }
                    } else {
                        Ok(func_expr)
                    }
                } else {
                    let op = self.parse_compare_op()?;
                    let value = self.parse_literal()?;
                    Ok(FilterExpr::Compare {
                        field: ident,
                        op,
                        value,
                    })
                }
            }
            other => Err(WireError::ODataQuery(format!(
                "unexpected token {other:?} in $filter"
            ))),
        }
    }

    fn parse_func_call(&mut self, func_name: &str) -> WireResult<FilterExpr> {
        if self.next() != Some(Token::LParen) {
            return Err(WireError::ODataQuery(format!(
                "expected '(' after '{func_name}'"
            )));
        }
        let field = match self.next() {
            Some(Token::Ident(f)) => f,
            other => {
                return Err(WireError::ODataQuery(format!(
                    "expected field name as first argument to '{func_name}', got {other:?}"
                )));
            }
        };
        if self.next() != Some(Token::Comma) {
            return Err(WireError::ODataQuery(format!(
                "expected ',' in '{func_name}' call"
            )));
        }
        let arg = match self.next() {
            Some(Token::StringLit(s)) => s,
            other => {
                return Err(WireError::ODataQuery(format!(
                    "expected string literal as second argument to '{func_name}', got {other:?}"
                )));
            }
        };
        if self.next() != Some(Token::RParen) {
            return Err(WireError::ODataQuery(format!(
                "expected ')' closing '{func_name}'"
            )));
        }
        match func_name.to_ascii_lowercase().as_str() {
            "contains" => Ok(FilterExpr::Contains { field, needle: arg }),
            "startswith" => Ok(FilterExpr::StartsWith { field, prefix: arg }),
            "endswith" => Ok(FilterExpr::EndsWith { field, suffix: arg }),
            other => Err(WireError::ODataQuery(format!(
                "unsupported OData $filter function '{other}'"
            ))),
        }
    }

    fn parse_compare_op(&mut self) -> WireResult<CompareOp> {
        match self.next() {
            Some(Token::Ident(op)) => match op.to_ascii_lowercase().as_str() {
                "eq" => Ok(CompareOp::Eq),
                "ne" => Ok(CompareOp::Ne),
                "gt" => Ok(CompareOp::Gt),
                "ge" => Ok(CompareOp::Ge),
                "lt" => Ok(CompareOp::Lt),
                "le" => Ok(CompareOp::Le),
                other => Err(WireError::ODataQuery(format!(
                    "expected comparison operator (eq/ne/gt/ge/lt/le), got '{other}'"
                ))),
            },
            other => Err(WireError::ODataQuery(format!(
                "expected comparison operator, got {other:?}"
            ))),
        }
    }

    fn parse_literal(&mut self) -> WireResult<FilterLiteral> {
        match self.next() {
            Some(Token::StringLit(s)) => Ok(FilterLiteral::String(s)),
            Some(Token::NumberLit(d)) => Ok(FilterLiteral::Number(d)),
            Some(Token::Ident(s)) => match s.to_ascii_lowercase().as_str() {
                "true" => Ok(FilterLiteral::Bool(true)),
                "false" => Ok(FilterLiteral::Bool(false)),
                "null" => Ok(FilterLiteral::Null),
                other => Err(WireError::ODataQuery(format!(
                    "unexpected unquoted identifier '{other}' as literal value (wrap strings in single quotes)"
                ))),
            },
            other => Err(WireError::ODataQuery(format!(
                "expected literal value in $filter, got {other:?}"
            ))),
        }
    }
}

fn parse_filter_expr(input: &str) -> WireResult<FilterExpr> {
    let tokens = tokenize_filter(input)?;
    if tokens.is_empty() {
        return Err(WireError::ODataQuery("empty $filter expression".into()));
    }
    let mut parser = FilterParser { tokens, pos: 0 };
    let expr = parser.parse_or()?;
    if let Some(extra) = parser.peek() {
        return Err(WireError::ODataQuery(format!(
            "unexpected trailing token {extra:?} in $filter"
        )));
    }
    Ok(expr)
}

fn lookup_field<'a>(entity: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = entity;
    for part in path.split('/') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn value_to_decimal(v: &Value) -> Option<Decimal> {
    match v {
        Value::Number(n) => n.to_string().parse::<Decimal>().ok(),
        Value::String(s) => s.trim().parse::<Decimal>().ok(),
        _ => None,
    }
}

fn eval_filter(expr: &FilterExpr, entity: &Value) -> bool {
    match expr {
        FilterExpr::And(a, b) => eval_filter(a, entity) && eval_filter(b, entity),
        FilterExpr::Or(a, b) => eval_filter(a, entity) || eval_filter(b, entity),
        FilterExpr::Not(inner) => !eval_filter(inner, entity),
        FilterExpr::Contains { field, needle } => lookup_field(entity, field)
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains(needle.as_str())),
        FilterExpr::StartsWith { field, prefix } => lookup_field(entity, field)
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with(prefix.as_str())),
        FilterExpr::EndsWith { field, suffix } => lookup_field(entity, field)
            .and_then(Value::as_str)
            .is_some_and(|s| s.ends_with(suffix.as_str())),
        FilterExpr::Compare { field, op, value } => {
            let actual = lookup_field(entity, field);
            eval_compare(actual, *op, value)
        }
    }
}

fn eval_compare(actual: Option<&Value>, op: CompareOp, literal: &FilterLiteral) -> bool {
    match (actual, literal) {
        (None | Some(Value::Null), FilterLiteral::Null) => {
            matches!(op, CompareOp::Eq | CompareOp::Ge | CompareOp::Le)
        }
        (Some(_), FilterLiteral::Null) => matches!(op, CompareOp::Ne),
        (None | Some(Value::Null), _) => matches!(op, CompareOp::Ne),
        (Some(v), FilterLiteral::Bool(b)) => match v.as_bool() {
            Some(ab) => match op {
                CompareOp::Eq => ab == *b,
                CompareOp::Ne => ab != *b,
                _ => false,
            },
            None => matches!(op, CompareOp::Ne),
        },
        (Some(v), FilterLiteral::Number(rhs)) => match value_to_decimal(v) {
            Some(lhs) => compare_ord(lhs.cmp(rhs), op),
            None => matches!(op, CompareOp::Ne),
        },
        (Some(v), FilterLiteral::String(rhs)) => {
            let lhs_owned;
            let lhs = match v {
                Value::String(s) => s.as_str(),
                other => {
                    lhs_owned = other.to_string();
                    lhs_owned.as_str()
                }
            };
            compare_ord(lhs.cmp(rhs.as_str()), op)
        }
    }
}

fn compare_ord(ord: Ordering, op: CompareOp) -> bool {
    match op {
        CompareOp::Eq => ord == Ordering::Equal,
        CompareOp::Ne => ord != Ordering::Equal,
        CompareOp::Gt => ord == Ordering::Greater,
        CompareOp::Ge => ord != Ordering::Less,
        CompareOp::Lt => ord == Ordering::Less,
        CompareOp::Le => ord != Ordering::Greater,
    }
}

fn compare_by_clauses(a: &Value, b: &Value, clauses: &[OrderByClause]) -> Ordering {
    for clause in clauses {
        let va = lookup_field(a, &clause.field);
        let vb = lookup_field(b, &clause.field);
        let raw_ord = compare_json_values(va, vb);
        let directed = match clause.direction {
            SortDirection::Asc => raw_ord,
            SortDirection::Desc => raw_ord.reverse(),
        };
        if directed != Ordering::Equal {
            return directed;
        }
    }
    Ordering::Equal
}

fn compare_json_values(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    match (a, b) {
        (None | Some(Value::Null), None | Some(Value::Null)) => Ordering::Equal,
        (None | Some(Value::Null), Some(_)) => Ordering::Less,
        (Some(_), None | Some(Value::Null)) => Ordering::Greater,
        (Some(va), Some(vb)) => {
            if let (Some(da), Some(db)) = (value_to_decimal(va), value_to_decimal(vb)) {
                return da.cmp(&db);
            }
            if let (Some(ba), Some(bb)) = (va.as_bool(), vb.as_bool()) {
                return ba.cmp(&bb);
            }
            if let (Some(sa), Some(sb)) = (va.as_str(), vb.as_str()) {
                return sa.cmp(sb);
            }
            va.to_string().cmp(&vb.to_string())
        }
    }
}

fn project_entity(val: Value, query: &ODataQuery, nav_props: &[&str]) -> Value {
    let Value::Object(mut map) = val else {
        return val;
    };

    let expand_all = query.expand.iter().any(|e| e == "*");
    for nav in nav_props {
        let keep_nav = expand_all || query.expand.iter().any(|e| e == nav);
        if !keep_nav {
            map.remove(*nav);
        }
    }

    if !query.select.is_empty() {
        let mut projected = Map::new();
        for key in &query.select {
            if let Some(v) = map.remove(key) {
                projected.insert(key.clone(), v);
            }
        }
        // Preserve explicitly expanded navigation properties alongside $select.
        for nav in nav_props {
            if (expand_all || query.expand.iter().any(|e| e == nav))
                && let Some(v) = map.remove(*nav)
            {
                projected.insert((*nav).to_string(), v);
            }
        }
        Value::Object(projected)
    } else {
        Value::Object(map)
    }
}

fn percent_decode(input: &str) -> WireResult<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(WireError::ODataQuery(format!(
                        "truncated percent-encoding in '{input}'"
                    )));
                }
                let hi = hex_val(bytes[i + 1])?;
                let lo = hex_val(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .map_err(|e| WireError::ODataQuery(format!("invalid UTF-8 in query string: {e}")))
}

fn hex_val(b: u8) -> WireResult<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(WireError::ODataQuery(format!(
            "invalid hex digit '{}' in percent-encoding",
            b as char
        ))),
    }
}

// ============================================================================
// Live Mountable Axum OData v4 Router
// ============================================================================

/// Builds a live, mountable Axum [`Router`] exposing all 5 SAP S/4HANA OData v4 services + `$metadata`.
pub fn odata_router(dataset: Arc<ODataDataset>) -> Router {
    Router::new()
        .route(
            "/sap/opu/odata4/bomcad/$metadata",
            get(handle_metadata),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product",
            get(handle_list_products),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/{segment}",
            get(handle_get_product_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM",
            get(handle_list_boms),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/{segment}",
            get(handle_get_bom_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
            get(handle_list_sales_orders).post(handle_create_sales_order),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/{segment}",
            get(handle_get_sales_order_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder",
            get(handle_list_purchase_orders),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/{segment}",
            get(handle_get_purchase_order_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader",
            get(handle_list_material_docs),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/{segment}",
            get(handle_get_material_doc_by_key),
        )
        .with_state(dataset)
}

async fn handle_metadata() -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    headers.insert(
        ODATA_VERSION_HEADER,
        HeaderValue::from_static(ODATA_VERSION_VALUE),
    );
    (StatusCode::OK, headers, metadata_xml()).into_response()
}

async fn handle_list_products(State(ds): State<Arc<ODataDataset>>, uri: Uri) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.products.read().expect("lock");
    collection_response("A_Product", &guard, &query, &["to_Plant"])
}

async fn handle_get_product_by_key(
    State(ds): State<Arc<ODataDataset>>,
    AxumPath(segment): AxumPath<String>,
    uri: Uri,
) -> Response {
    let Some(key) = parse_entity_key(&segment, "A_Product") else {
        return odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData resource segment '{segment}'"),
        );
    };
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.products.read().expect("lock");
    match guard.iter().find(|p| p.product == key) {
        Some(entity) => single_entity_response("A_Product", entity, &query, &["to_Plant"]),
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("A_Product('{key}') not found"),
        ),
    }
}

async fn handle_list_boms(State(ds): State<Arc<ODataDataset>>, uri: Uri) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.boms.read().expect("lock");
    collection_response("MaterialBOM", &guard, &query, &["to_BillOfMaterialItem"])
}

async fn handle_get_bom_by_key(
    State(ds): State<Arc<ODataDataset>>,
    AxumPath(segment): AxumPath<String>,
    uri: Uri,
) -> Response {
    let Some(key) = parse_entity_key(&segment, "MaterialBOM") else {
        return odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData resource segment '{segment}'"),
        );
    };
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.boms.read().expect("lock");
    match guard.iter().find(|b| b.bill_of_material == key) {
        Some(entity) => {
            single_entity_response("MaterialBOM", entity, &query, &["to_BillOfMaterialItem"])
        }
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("MaterialBOM('{key}') not found"),
        ),
    }
}

async fn handle_list_sales_orders(State(ds): State<Arc<ODataDataset>>, uri: Uri) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.sales_orders.read().expect("lock");
    collection_response("A_SalesOrder", &guard, &query, &["to_Item"])
}

async fn handle_get_sales_order_by_key(
    State(ds): State<Arc<ODataDataset>>,
    AxumPath(segment): AxumPath<String>,
    uri: Uri,
) -> Response {
    let Some(key) = parse_entity_key(&segment, "A_SalesOrder") else {
        return odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData resource segment '{segment}'"),
        );
    };
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.sales_orders.read().expect("lock");
    match guard.iter().find(|o| o.sales_order == key) {
        Some(entity) => single_entity_response("A_SalesOrder", entity, &query, &["to_Item"]),
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("A_SalesOrder('{key}') not found"),
        ),
    }
}

async fn handle_create_sales_order(
    State(ds): State<Arc<ODataDataset>>,
    Json(req): Json<CreateSalesOrderRequest>,
) -> Response {
    let created = match ds.create_sales_order(req) {
        Ok(c) => c,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let mut body = match serde_json::to_value(&created) {
        Ok(Value::Object(m)) => m,
        _ => return odata_error(StatusCode::INTERNAL_SERVER_ERROR, "serialization error".into()),
    };
    body.insert(
        "@odata.context".to_string(),
        Value::String(format!("{ODATA_BASE_PATH}/$metadata#A_SalesOrder/$entity")),
    );

    let location = format!(
        "{ODATA_BASE_PATH}/API_SALES_ORDER_SRV/A_SalesOrder('{}')",
        created.sales_order
    );
    let mut headers = odata_json_headers();
    if let Ok(loc_val) = HeaderValue::from_str(&location) {
        headers.insert(header::LOCATION, loc_val);
    }
    (StatusCode::CREATED, headers, Json(Value::Object(body))).into_response()
}

async fn handle_list_purchase_orders(State(ds): State<Arc<ODataDataset>>, uri: Uri) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.purchase_orders.read().expect("lock");
    collection_response(
        "PurchaseOrder",
        &guard,
        &query,
        &["to_PurchaseOrderItem"],
    )
}

async fn handle_get_purchase_order_by_key(
    State(ds): State<Arc<ODataDataset>>,
    AxumPath(segment): AxumPath<String>,
    uri: Uri,
) -> Response {
    let Some(key) = parse_entity_key(&segment, "PurchaseOrder") else {
        return odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData resource segment '{segment}'"),
        );
    };
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.purchase_orders.read().expect("lock");
    match guard.iter().find(|p| p.purchase_order == key) {
        Some(entity) => single_entity_response(
            "PurchaseOrder",
            entity,
            &query,
            &["to_PurchaseOrderItem"],
        ),
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("PurchaseOrder('{key}') not found"),
        ),
    }
}

async fn handle_list_material_docs(State(ds): State<Arc<ODataDataset>>, uri: Uri) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.material_documents.read().expect("lock");
    collection_response(
        "A_MaterialDocumentHeader",
        &guard,
        &query,
        &["to_MaterialDocumentItem"],
    )
}

async fn handle_get_material_doc_by_key(
    State(ds): State<Arc<ODataDataset>>,
    AxumPath(segment): AxumPath<String>,
    uri: Uri,
) -> Response {
    let Some(key) = parse_entity_key(&segment, "A_MaterialDocumentHeader") else {
        return odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData resource segment '{segment}'"),
        );
    };
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let guard = ds.material_documents.read().expect("lock");
    match guard.iter().find(|d| d.material_document == key) {
        Some(entity) => single_entity_response(
            "A_MaterialDocumentHeader",
            entity,
            &query,
            &["to_MaterialDocumentItem"],
        ),
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("A_MaterialDocumentHeader('{key}') not found"),
        ),
    }
}

fn collection_response<T: Serialize>(
    entity_set: &str,
    items: &[T],
    query: &ODataQuery,
    nav_props: &[&str],
) -> Response {
    let (total_count, values) = match query.apply(items, nav_props) {
        Ok(r) => r,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };

    let context = if query.select.is_empty() {
        format!("{ODATA_BASE_PATH}/$metadata#{entity_set}")
    } else {
        format!(
            "{ODATA_BASE_PATH}/$metadata#{entity_set}({})",
            query.select.join(",")
        )
    };

    let mut body = Map::new();
    body.insert("@odata.context".to_string(), Value::String(context));
    if query.count {
        body.insert("@odata.count".to_string(), json!(total_count));
    }
    body.insert("value".to_string(), Value::Array(values));

    (StatusCode::OK, odata_json_headers(), Json(Value::Object(body))).into_response()
}

fn single_entity_response<T: Serialize>(
    entity_set: &str,
    entity: &T,
    query: &ODataQuery,
    nav_props: &[&str],
) -> Response {
    let raw = match serde_json::to_value(entity) {
        Ok(v) => v,
        Err(e) => return odata_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let projected = project_entity(raw, query, nav_props);
    let Value::Object(mut map) = projected else {
        return odata_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "entity did not serialize as JSON object".into(),
        );
    };
    let context = if query.select.is_empty() {
        format!("{ODATA_BASE_PATH}/$metadata#{entity_set}/$entity")
    } else {
        format!(
            "{ODATA_BASE_PATH}/$metadata#{entity_set}({})/$entity",
            query.select.join(",")
        )
    };
    map.insert("@odata.context".to_string(), Value::String(context));

    (StatusCode::OK, odata_json_headers(), Json(Value::Object(map))).into_response()
}

fn parse_entity_key(segment: &str, entity_set: &str) -> Option<String> {
    let rest = segment.strip_prefix(entity_set)?;
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    // Support both A_Product('MATNR') and A_Product(Product='MATNR')
    let key_part = if let Some((_, rhs)) = inner.split_once('=') {
        rhs.trim()
    } else {
        inner
    };
    if let Some(quoted) = key_part.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Some(quoted.replace("''", "'"))
    } else if !key_part.is_empty() {
        Some(key_part.to_string())
    } else {
        None
    }
}

fn odata_json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; odata.metadata=minimal; charset=utf-8"),
    );
    headers.insert(
        ODATA_VERSION_HEADER,
        HeaderValue::from_static(ODATA_VERSION_VALUE),
    );
    headers
}

fn odata_error(status: StatusCode, message: String) -> Response {
    let payload = json!({
        "error": {
            "code": status.as_u16().to_string(),
            "message": message,
        }
    });
    (status, odata_json_headers(), Json(payload)).into_response()
}
