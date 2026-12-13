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
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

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

pub(crate) fn checked_round_money_scale(v: Decimal, dp: u32, field: &str) -> WireResult<Decimal> {
    let mut r = v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
    if r.scale() < dp {
        let shift = dp - r.scale();
        let Some(factor) = 10i128.checked_pow(shift) else {
            return Err(WireError::ODataValidation(format!(
                "{field} overflows decimal precision"
            )));
        };
        const MAX_DECIMAL_MANTISSA: u128 = (1u128 << 96) - 1;
        let fits = r
            .mantissa()
            .checked_mul(factor)
            .is_some_and(|scaled| scaled.unsigned_abs() <= MAX_DECIMAL_MANTISSA);
        if !fits {
            return Err(WireError::ODataValidation(format!(
                "{field} overflows decimal precision"
            )));
        }
        r.rescale(dp);
    }
    Ok(r)
}

fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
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

    /// Hydrates all 5 S/4HANA OData v4 entity sets directly from an [`S4Extract`],
    /// saturating on hostile Decimal overflows so server startup never panics.
    pub fn from_s4_extract(extract: &S4Extract) -> Self {
        Self::from_s4_extract_inner(extract, false)
            .expect("non-strict S/4 extract hydration is infallible")
    }

    /// Strictly hydrates all 5 S/4HANA OData v4 entity sets from an [`S4Extract`],
    /// returning `Err(WireError::ODataValidation(_))` if any `VBAP` or `EKPO` total overflows.
    pub fn try_from_s4_extract(extract: &S4Extract) -> WireResult<Self> {
        Self::from_s4_extract_inner(extract, true)
    }

    fn from_s4_extract_inner(extract: &S4Extract, strict: bool) -> WireResult<Self> {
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
        *write_lock(&ds.products) = products;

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
        *write_lock(&ds.boms) = boms;

        // 3. A_SalesOrder (VBAK + VBAP)
        let mut vbap_by_so: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for p in &extract.vbap {
            vbap_by_so.entry(p.vbeln.as_str()).or_default().push(p);
        }
        let mut sales_orders: Vec<SalesOrderEntity> = Vec::with_capacity(extract.vbak.len());
        for h in &extract.vbak {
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
            let total_net = if strict {
                items
                    .iter()
                    .try_fold(Decimal::ZERO, |acc, i| acc.checked_add(i.net_amount))
                    .ok_or_else(|| {
                        WireError::ODataValidation(format!(
                            "S/4 VBAK '{}' VBAP.NETWR sum overflow",
                            h.vbeln
                        ))
                    })?
            } else {
                items
                    .iter()
                    .fold(Decimal::ZERO, |acc, i| acc.saturating_add(i.net_amount))
            };
            let plant = items
                .first()
                .map(|i| i.production_plant.clone())
                .unwrap_or_default();
            sales_orders.push(SalesOrderEntity {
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
            });
        }
        *write_lock(&ds.sales_orders) = sales_orders;

        // 4. PurchaseOrder (EKKO + EKPO)
        let mut ekpo_by_po: BTreeMap<&str, Vec<_>> = BTreeMap::new();
        for p in &extract.ekpo {
            ekpo_by_po.entry(p.ebeln.as_str()).or_default().push(p);
        }
        let mut purchase_orders: Vec<PurchaseOrderEntity> = Vec::with_capacity(extract.ekko.len());
        for h in &extract.ekko {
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
            let dp = Currency::new(&h.waers).map(|c| c.minor_units()).unwrap_or(2);
            let total_net = if strict {
                items.iter().try_fold(Decimal::ZERO, |acc, i| {
                    let line_ext = i
                        .order_quantity
                        .checked_mul(i.net_price_amount)
                        .ok_or_else(|| {
                            WireError::ODataValidation(format!(
                                "S/4 EKKO '{}' item '{}' EKPO.MENGE * NETPR overflow",
                                h.ebeln, i.purchase_order_item
                            ))
                        })?
                        .round_dp(dp);
                    acc.checked_add(line_ext).ok_or_else(|| {
                        WireError::ODataValidation(format!(
                            "S/4 EKKO '{}' total net amount sum overflow",
                            h.ebeln
                        ))
                    })
                })?
            } else {
                items.iter().fold(Decimal::ZERO, |acc, i| {
                    let line_ext = i
                        .order_quantity
                        .saturating_mul(i.net_price_amount)
                        .round_dp(dp);
                    acc.saturating_add(line_ext)
                })
            };
            let plant = items.first().map(|i| i.plant.clone()).unwrap_or_default();
            purchase_orders.push(PurchaseOrderEntity {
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
            });
        }
        *write_lock(&ds.purchase_orders) = purchase_orders;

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
        *write_lock(&ds.material_documents) = mat_docs;

        Ok(ds)
    }

    pub fn add_product(&self, entity: ProductEntity) {
        write_lock(&self.products).push(entity);
    }

    pub fn add_bom(&self, entity: MaterialBomEntity) {
        write_lock(&self.boms).push(entity);
    }

    pub fn add_sales_order(&self, entity: SalesOrderEntity) {
        write_lock(&self.sales_orders).push(entity);
    }

    pub fn add_purchase_order(&self, entity: PurchaseOrderEntity) {
        write_lock(&self.purchase_orders).push(entity);
    }

    pub fn add_material_document(&self, entity: MaterialDocumentHeaderEntity) {
        write_lock(&self.material_documents).push(entity);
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
        read_lock(&self.sales_orders).len()
    }

    pub(crate) fn snapshot_products(&self) -> Vec<ProductEntity> {
        read_lock(&self.products).clone()
    }

    pub(crate) fn snapshot_boms(&self) -> Vec<MaterialBomEntity> {
        read_lock(&self.boms).clone()
    }

    pub(crate) fn snapshot_sales_orders(&self) -> Vec<SalesOrderEntity> {
        read_lock(&self.sales_orders).clone()
    }

    pub(crate) fn snapshot_purchase_orders(&self) -> Vec<PurchaseOrderEntity> {
        read_lock(&self.purchase_orders).clone()
    }

    pub(crate) fn snapshot_material_documents(&self) -> Vec<MaterialDocumentHeaderEntity> {
        read_lock(&self.material_documents).clone()
    }

    pub(crate) fn create_sales_order(&self, req: CreateSalesOrderRequest) -> WireResult<SalesOrderEntity> {
        let validated = validate_create_sales_order_request(req)?;

        let mut orders = write_lock(&self.sales_orders);
        let so_id = match validated.explicit_sales_order {
            Some(explicit) => {
                if orders.iter().any(|o| o.sales_order == explicit) {
                    return Err(WireError::ODataValidation(format!(
                        "SalesOrder '{explicit}' already exists"
                    )));
                }
                explicit
            }
            None => {
                let mut seq = write_lock(&self.next_so_seq);
                loop {
                    *seq = seq.checked_add(1).ok_or_else(|| {
                        WireError::ODataValidation("SalesOrder sequence overflow".into())
                    })?;
                    let candidate = format!("SO-{}", *seq);
                    if !orders.iter().any(|o| o.sales_order == candidate) {
                        break candidate;
                    }
                }
            }
        };

        let items: Vec<SalesOrderItemEntity> = validated
            .items
            .into_iter()
            .map(|it| SalesOrderItemEntity {
                sales_order: so_id.clone(),
                sales_order_item: it.sales_order_item,
                material: it.material,
                item_text: it.item_text,
                requested_quantity: it.requested_quantity,
                requested_quantity_unit: it.requested_quantity_unit,
                net_amount: it.net_amount,
                production_plant: it.production_plant,
            })
            .collect();

        let created = SalesOrderEntity {
            sales_order: so_id,
            sales_order_type: validated.sales_order_type,
            sales_organization: validated.sales_organization,
            sold_to_party: validated.sold_to_party,
            purchase_order_by_customer: validated.purchase_order_by_customer,
            transaction_currency: validated.currency.as_str().to_string(),
            total_net_amount: validated.total_net_amount,
            sales_order_date: validated.sales_order_date,
            requested_delivery_date: validated.requested_delivery_date,
            overall_status: "A".to_string(),
            plant: validated.plant,
            to_item: items,
        };
        orders.push(created.clone());
        Ok(created)
    }
}

pub(crate) struct ValidatedCreateSalesOrderItem {
    pub sales_order_item: String,
    pub material: String,
    pub item_text: String,
    pub requested_quantity: Decimal,
    pub requested_quantity_unit: String,
    pub net_amount: Decimal,
    pub unit_price: Decimal,
    pub production_plant: String,
}

pub(crate) struct ValidatedCreateSalesOrder {
    pub explicit_sales_order: Option<String>,
    pub sales_order_type: String,
    pub sales_organization: String,
    pub sold_to_party: String,
    pub purchase_order_by_customer: String,
    pub currency: Currency,
    pub total_net_amount: Decimal,
    pub sales_order_date: Option<NaiveDate>,
    pub requested_delivery_date: Option<NaiveDate>,
    pub plant: String,
    pub items: Vec<ValidatedCreateSalesOrderItem>,
}

pub(crate) fn validate_create_sales_order_request(
    req: CreateSalesOrderRequest,
) -> WireResult<ValidatedCreateSalesOrder> {
    let sales_organization = req.sales_organization.trim().to_string();
    if sales_organization.is_empty() {
        return Err(WireError::ODataValidation(
            "SalesOrganization is required".into(),
        ));
    }
    let sold_to_party = req.sold_to_party.trim().to_string();
    if sold_to_party.is_empty() {
        return Err(WireError::ODataValidation(
            "SoldToParty is required".into(),
        ));
    }
    let sales_order_type = req.sales_order_type.trim().to_string();
    if sales_order_type.is_empty() {
        return Err(WireError::ODataValidation(
            "SalesOrderType cannot be empty".into(),
        ));
    }
    let purchase_order_by_customer = req.purchase_order_by_customer.trim().to_string();
    let req_plant = req.plant.trim().to_string();
    let currency = Currency::new(&req.transaction_currency)?;
    let dp = currency.minor_units();

    let mut prepared_items = Vec::with_capacity(req.to_item.len());
    let mut seen_item_nos: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut computed_total = Decimal::ZERO;
    for (idx, it) in req.to_item.into_iter().enumerate() {
        let material = it.material.trim().to_string();
        if material.is_empty() {
            return Err(WireError::ODataValidation(format!(
                "to_Item[{idx}].Material cannot be empty"
            )));
        }
        let requested_quantity_unit = it.requested_quantity_unit.trim().to_string();
        if requested_quantity_unit.is_empty() {
            return Err(WireError::ODataValidation(format!(
                "to_Item[{idx}].RequestedQuantityUnit cannot be empty"
            )));
        }
        if it.requested_quantity <= Decimal::ZERO {
            return Err(WireError::ODataValidation(format!(
                "to_Item[{idx}].RequestedQuantity must be positive"
            )));
        }
        if let Some(n) = it.net_amount
            && n < Decimal::ZERO
        {
            return Err(WireError::ODataValidation(format!(
                "to_Item[{idx}].NetAmount cannot be negative, got {n}"
            )));
        }
        if let Some(u) = it.unit_price
            && u < Decimal::ZERO
        {
            return Err(WireError::ODataValidation(format!(
                "to_Item[{idx}].UnitPrice cannot be negative, got {u}"
            )));
        }
        let (net_amount, unit_price) = match (it.net_amount, it.unit_price) {
            (Some(n), Some(u)) => {
                let rounded_n =
                    checked_round_money_scale(n, dp, &format!("to_Item[{idx}].NetAmount"))?;
                let raw = it.requested_quantity.checked_mul(u).ok_or_else(|| {
                    WireError::ODataValidation(format!(
                        "to_Item[{idx}] amount overflow (RequestedQuantity * UnitPrice)"
                    ))
                })?;
                let rounded_expected =
                    checked_round_money_scale(raw, dp, &format!("to_Item[{idx}].NetAmount"))?;
                let diff = rounded_n.checked_sub(rounded_expected).ok_or_else(|| {
                    WireError::ODataValidation(format!(
                        "to_Item[{idx}].NetAmount reconciliation overflow"
                    ))
                })?;
                if diff.abs() > Decimal::new(1, dp) {
                    return Err(WireError::ODataValidation(format!(
                        "to_Item[{idx}].NetAmount ({rounded_n}) does not reconcile with RequestedQuantity * UnitPrice ({rounded_expected})"
                    )));
                }
                (rounded_n, u)
            }
            (Some(n), None) => {
                let rounded_n =
                    checked_round_money_scale(n, dp, &format!("to_Item[{idx}].NetAmount"))?;
                let derived_u = rounded_n
                    .checked_div(it.requested_quantity)
                    .map(|v| v.round_dp_with_strategy(dp.max(4), RoundingStrategy::MidpointNearestEven))
                    .unwrap_or(Decimal::ZERO);
                (rounded_n, derived_u)
            }
            (None, Some(u)) => {
                let raw = it.requested_quantity.checked_mul(u).ok_or_else(|| {
                    WireError::ODataValidation(format!(
                        "to_Item[{idx}] amount overflow (RequestedQuantity * UnitPrice)"
                    ))
                })?;
                let rounded_n =
                    checked_round_money_scale(raw, dp, &format!("to_Item[{idx}].NetAmount"))?;
                (rounded_n, u)
            }
            (None, None) => (
                checked_round_money_scale(Decimal::ZERO, dp, "NetAmount")?,
                Decimal::ZERO,
            ),
        };
        computed_total = computed_total.checked_add(net_amount).ok_or_else(|| {
            WireError::ODataValidation("TotalNetAmount overflow when summing items".into())
        })?;
        let prod_plant = it.production_plant.trim();
        let plant = if prod_plant.is_empty() {
            req_plant.clone()
        } else {
            prod_plant.to_string()
        };
        let item_no = match it.sales_order_item {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(WireError::ODataValidation(format!(
                        "to_Item[{idx}].SalesOrderItem cannot be empty or whitespace-only"
                    )));
                }
                trimmed.to_string()
            }
            None => format!("{:06}", (idx + 1) * 10),
        };
        if !seen_item_nos.insert(item_no.clone()) {
            return Err(WireError::ODataValidation(format!(
                "duplicate to_Item SalesOrderItem '{item_no}'"
            )));
        }
        prepared_items.push(ValidatedCreateSalesOrderItem {
            sales_order_item: item_no,
            material,
            item_text: it.item_text,
            requested_quantity: it.requested_quantity,
            requested_quantity_unit,
            net_amount,
            unit_price,
            production_plant: plant,
        });
    }

    let rounded_computed = checked_round_money_scale(computed_total, dp, "TotalNetAmount")?;
    let total_net_amount = match req.total_net_amount {
        Some(t) => {
            if t < Decimal::ZERO {
                return Err(WireError::ODataValidation(format!(
                    "TotalNetAmount cannot be negative, got {t}"
                )));
            }
            let rounded_t = checked_round_money_scale(t, dp, "TotalNetAmount")?;
            if rounded_t != rounded_computed {
                return Err(WireError::ODataValidation(format!(
                    "TotalNetAmount ({rounded_t}) does not reconcile with sum(to_Item[*].NetAmount) ({rounded_computed})"
                )));
            }
            rounded_t
        }
        None => rounded_computed,
    };
    let plant = if !req_plant.is_empty() {
        req_plant
    } else {
        prepared_items
            .first()
            .map(|i| i.production_plant.clone())
            .unwrap_or_default()
    };

    let explicit_sales_order = match req.sales_order {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                if trimmed.chars().any(|c| c.is_control() || c == '/') {
                    return Err(WireError::ODataValidation(format!(
                        "SalesOrder '{trimmed}' cannot contain control characters or '/'"
                    )));
                }
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    Ok(ValidatedCreateSalesOrder {
        explicit_sales_order,
        sales_order_type,
        sales_organization,
        sold_to_party,
        purchase_order_by_customer,
        currency,
        total_net_amount,
        sales_order_date: req.sales_order_date,
        requested_delivery_date: req.requested_delivery_date,
        plant,
        items: prepared_items,
    })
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
    Date(NaiveDate),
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
    Truthy {
        field: String,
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

impl Drop for FilterExpr {
    fn drop(&mut self) {
        let mut stack: Vec<FilterExpr> = Vec::new();
        let placeholder = || FilterExpr::Compare {
            field: String::new(),
            op: CompareOp::Eq,
            value: FilterLiteral::Null,
        };
        match self {
            FilterExpr::And(a, b) | FilterExpr::Or(a, b) => {
                stack.push(std::mem::replace(a.as_mut(), placeholder()));
                stack.push(std::mem::replace(b.as_mut(), placeholder()));
            }
            FilterExpr::Not(inner) => {
                stack.push(std::mem::replace(inner.as_mut(), placeholder()));
            }
            _ => {}
        }
        while let Some(mut node) = stack.pop() {
            match &mut node {
                FilterExpr::And(a, b) | FilterExpr::Or(a, b) => {
                    stack.push(std::mem::replace(a.as_mut(), placeholder()));
                    stack.push(std::mem::replace(b.as_mut(), placeholder()));
                }
                FilterExpr::Not(inner) => {
                    stack.push(std::mem::replace(inner.as_mut(), placeholder()));
                }
                _ => {}
            }
        }
    }
}

const EDM_BOOLEAN_FIELDS: &[&str] = &["IsPhantom", "IsPhantomItem"];

fn is_reserved_filter_keyword(ident: &str) -> bool {
    matches!(
        ident.to_ascii_lowercase().as_str(),
        "true"
            | "false"
            | "null"
            | "and"
            | "or"
            | "not"
            | "eq"
            | "ne"
            | "gt"
            | "ge"
            | "lt"
            | "le"
    )
}

impl FilterExpr {
    fn referenced_fields(&self) -> Vec<&str> {
        let mut fields = Vec::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                FilterExpr::Compare { field, .. }
                | FilterExpr::Truthy { field }
                | FilterExpr::Contains { field, .. }
                | FilterExpr::StartsWith { field, .. }
                | FilterExpr::EndsWith { field, .. } => fields.push(field.as_str()),
                FilterExpr::And(a, b) | FilterExpr::Or(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                FilterExpr::Not(inner) => stack.push(inner),
            }
        }
        fields
    }

    fn truthy_fields(&self) -> Vec<&str> {
        let mut fields = Vec::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            match node {
                FilterExpr::Truthy { field } => fields.push(field.as_str()),
                FilterExpr::And(a, b) | FilterExpr::Or(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                FilterExpr::Not(inner) => stack.push(inner),
                FilterExpr::Compare { .. }
                | FilterExpr::Contains { .. }
                | FilterExpr::StartsWith { .. }
                | FilterExpr::EndsWith { .. } => {}
            }
        }
        fields
    }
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

        let mut seen_system_opts: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        for pair in trimmed.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
            let decoded_k = percent_decode(raw_k)?;
            let k = decoded_k.trim();
            let v = percent_decode(raw_v)?;
            if k.starts_with('$') && !seen_system_opts.insert(k.to_string()) {
                return Err(WireError::ODataQuery(format!(
                    "duplicate OData system query option '{k}'"
                )));
            }
            match k {
                "$filter" => {
                    if v.trim().is_empty() {
                        return Err(WireError::ODataQuery(
                            "empty $filter system query option".into(),
                        ));
                    }
                    q.filter = Some(parse_filter_expr(&v)?);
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

    /// Validates that every `$expand` entry is either `"*"` or a valid navigation property in `nav_props`.
    pub fn validate_expand_fields(&self, nav_props: &[&str]) -> WireResult<()> {
        for nav in &self.expand {
            if nav != "*" && !nav_props.contains(&nav.as_str()) {
                return Err(WireError::ODataQuery(format!(
                    "unknown $expand navigation property '{nav}'"
                )));
            }
        }
        Ok(())
    }

    /// Validates that every field path referenced in `$filter` belongs to `allowed_fields`,
    /// and that standalone boolean predicates (`FilterExpr::Truthy`) reference `Edm.Boolean` fields.
    pub fn validate_filter_fields(&self, allowed_fields: &[&str]) -> WireResult<()> {
        if let Some(ref expr) = self.filter {
            for field in expr.referenced_fields() {
                if !allowed_fields.contains(&field) {
                    return Err(WireError::ODataQuery(format!(
                        "unknown field '{field}' in $filter"
                    )));
                }
            }
            for field in expr.truthy_fields() {
                let leaf = field.rsplit('/').next().unwrap_or(field);
                if !EDM_BOOLEAN_FIELDS.contains(&leaf) {
                    return Err(WireError::ODataQuery(format!(
                        "non-boolean field '{field}' cannot be used as standalone boolean predicate in $filter"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Validates that every field referenced in `$filter`, `$orderby`, and `$select`
    /// belongs to `allowed_fields`.
    pub fn validate_schema_fields(&self, allowed_fields: &[&str]) -> WireResult<()> {
        self.validate_filter_fields(allowed_fields)?;
        for clause in &self.orderby {
            if !allowed_fields.contains(&clause.field.as_str()) {
                return Err(WireError::ODataQuery(format!(
                    "unknown field '{}' in $orderby",
                    clause.field
                )));
            }
        }
        self.validate_select_fields(allowed_fields)?;
        Ok(())
    }

    /// Validates that every field referenced in `$select` belongs to `allowed_fields`.
    pub fn validate_select_fields(&self, allowed_fields: &[&str]) -> WireResult<()> {
        for field in &self.select {
            if !allowed_fields.contains(&field.as_str()) {
                return Err(WireError::ODataQuery(format!(
                    "unknown field '{field}' in $select"
                )));
            }
        }
        Ok(())
    }

    /// Evaluates this query (`$filter`, `$orderby`, `$count`, `$skip`, `$top`, `$expand`, `$select`)
    /// over a collection of serializable entities and returns `(total_filtered_count, projected_json_values)`.
    pub fn apply<T: Serialize>(
        &self,
        items: &[T],
        nav_props: &[&str],
    ) -> WireResult<(usize, Vec<Value>)> {
        self.validate_expand_fields(nav_props)?;

        let serialized: Vec<Value> = items
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;

        if !serialized.is_empty() {
            const NULLABLE_OPTIONAL_FIELDS: &[&str] = &[
                "ValidityStartDate",
                "ValidityEndDate",
                "SalesOrderDate",
                "RequestedDeliveryDate",
                "PurchaseOrderDate",
            ];
            let field_exists = |field: &str| {
                serialized.iter().any(|val| lookup_field(val, field).is_some())
                    || NULLABLE_OPTIONAL_FIELDS.contains(&field)
            };
            if let Some(ref expr) = self.filter {
                for field in expr.referenced_fields() {
                    if !field_exists(field) {
                        return Err(WireError::ODataQuery(format!(
                            "unknown field '{field}' in $filter"
                        )));
                    }
                }
                for field in expr.truthy_fields() {
                    let leaf = field.rsplit('/').next().unwrap_or(field);
                    let mut saw_bool = false;
                    for val in &serialized {
                        if let Some(v) = lookup_field(val, field) {
                            if v.is_boolean() {
                                saw_bool = true;
                            } else if !v.is_null() {
                                return Err(WireError::ODataQuery(format!(
                                    "non-boolean field '{field}' cannot be used as standalone boolean predicate in $filter"
                                )));
                            }
                        }
                    }
                    if !saw_bool && !EDM_BOOLEAN_FIELDS.contains(&leaf) {
                        return Err(WireError::ODataQuery(format!(
                            "non-boolean field '{field}' cannot be used as standalone boolean predicate in $filter"
                        )));
                    }
                }
            }
            for clause in &self.orderby {
                if !field_exists(&clause.field) {
                    return Err(WireError::ODataQuery(format!(
                        "unknown field '{}' in $orderby",
                        clause.field
                    )));
                }
            }
            for field in &self.select {
                if !field_exists(field) {
                    return Err(WireError::ODataQuery(format!(
                        "unknown field '{field}' in $select"
                    )));
                }
            }
        }

        let mut rows: Vec<Value> = Vec::with_capacity(serialized.len());
        for val in serialized {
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
    DateLit(NaiveDate),
    LParen,
    RParen,
    Comma,
}

const MAX_FILTER_LEN: usize = 8_192;
const MAX_FILTER_TOKENS: usize = 512;
const MAX_FILTER_DEPTH: usize = 32;
const MAX_FILTER_NODES: usize = 256;

fn tokenize_filter(input: &str) -> WireResult<Vec<Token>> {
    if input.len() > MAX_FILTER_LEN {
        return Err(WireError::ODataQuery(format!(
            "$filter length {} exceeds maximum of {MAX_FILTER_LEN} bytes",
            input.len()
        )));
    }
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if tokens.len() >= MAX_FILTER_TOKENS {
            return Err(WireError::ODataQuery(format!(
                "$filter exceeds maximum of {MAX_FILTER_TOKENS} tokens"
            )));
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
                // Lex ISO Edm.Date literals `YYYY-MM-DD` before numeric literals.
                if c.is_ascii_digit()
                    && i + 10 <= chars.len()
                    && chars[i..i + 4].iter().all(char::is_ascii_digit)
                    && chars[i + 4] == '-'
                    && chars[i + 5..i + 7].iter().all(char::is_ascii_digit)
                    && chars[i + 7] == '-'
                    && chars[i + 8..i + 10].iter().all(char::is_ascii_digit)
                    && !chars
                        .get(i + 10)
                        .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '.')
                {
                    let raw: String = chars[i..i + 10].iter().collect();
                    let date = NaiveDate::parse_from_str(&raw, "%Y-%m-%d").map_err(|_| {
                        WireError::ODataQuery(format!(
                            "invalid ISO date literal '{raw}' in $filter"
                        ))
                    })?;
                    i += 10;
                    tokens.push(Token::DateLit(date));
                    continue;
                }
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
    depth: usize,
    nodes: usize,
}

impl FilterParser {
    fn enter_depth(&mut self) -> WireResult<()> {
        self.depth += 1;
        if self.depth > MAX_FILTER_DEPTH {
            return Err(WireError::ODataQuery(format!(
                "$filter nesting depth exceeds maximum of {MAX_FILTER_DEPTH}"
            )));
        }
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn count_node(&mut self) -> WireResult<()> {
        self.nodes += 1;
        if self.nodes > MAX_FILTER_NODES {
            return Err(WireError::ODataQuery(format!(
                "$filter complexity exceeds maximum of {MAX_FILTER_NODES} AST nodes"
            )));
        }
        Ok(())
    }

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
            self.count_node()?;
            let right = self.parse_and()?;
            left = FilterExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> WireResult<FilterExpr> {
        let mut left = self.parse_not()?;
        while self.peek_ident_eq("and") {
            self.next();
            self.count_node()?;
            let right = self.parse_not()?;
            left = FilterExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> WireResult<FilterExpr> {
        if self.peek_ident_eq("not") {
            self.next();
            self.enter_depth()?;
            self.count_node()?;
            let res = self.parse_not();
            self.leave_depth();
            let inner = res?;
            Ok(FilterExpr::Not(Box::new(inner)))
        } else {
            self.parse_primary()
        }
    }

    fn parse_primary(&mut self) -> WireResult<FilterExpr> {
        match self.peek() {
            Some(Token::LParen) => {
                self.next();
                self.enter_depth()?;
                let res = self.parse_or();
                self.leave_depth();
                let expr = res?;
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
                    self.count_node()?;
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
                            self.count_node()?;
                            Ok(FilterExpr::Not(Box::new(func_expr)))
                        } else {
                            Ok(func_expr)
                        }
                    } else {
                        Ok(func_expr)
                    }
                } else {
                    self.count_node()?;
                    if is_reserved_filter_keyword(&ident) {
                        return Err(WireError::ODataQuery(format!(
                            "unexpected keyword '{ident}' where property name was expected in $filter"
                        )));
                    }
                    let is_standalone_bool = match self.peek() {
                        None | Some(Token::RParen) => true,
                        Some(Token::Ident(next_kw)) => {
                            next_kw.eq_ignore_ascii_case("and")
                                || next_kw.eq_ignore_ascii_case("or")
                        }
                        _ => false,
                    };
                    if is_standalone_bool {
                        Ok(FilterExpr::Truthy { field: ident })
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
            Some(Token::Ident(f)) => {
                if is_reserved_filter_keyword(&f) {
                    return Err(WireError::ODataQuery(format!(
                        "unexpected keyword '{f}' as field argument to '{func_name}'"
                    )));
                }
                f
            }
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
            Some(Token::DateLit(d)) => Ok(FilterLiteral::Date(d)),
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
    let mut parser = FilterParser {
        tokens,
        pos: 0,
        depth: 0,
        nodes: 0,
    };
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
        FilterExpr::Truthy { field } => lookup_field(entity, field)
            .and_then(Value::as_bool)
            .unwrap_or(false),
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
        (Some(v), FilterLiteral::Date(rhs)) => match v
            .as_str()
            .and_then(|s| s.get(..10))
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        {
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

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum JsonSortKey<'a> {
    Null,
    Bool(bool),
    Numeric(Decimal),
    OtherNumber(String),
    String(&'a str),
    Array(String),
    Object(String),
}

fn json_sort_key(v: Option<&Value>) -> JsonSortKey<'_> {
    match v {
        None | Some(Value::Null) => JsonSortKey::Null,
        Some(Value::Bool(b)) => JsonSortKey::Bool(*b),
        Some(Value::Number(n)) => {
            let s = n.to_string();
            if let Ok(d) = s.parse::<Decimal>() {
                JsonSortKey::Numeric(d)
            } else {
                JsonSortKey::OtherNumber(s)
            }
        }
        Some(Value::String(s)) => {
            if let Ok(d) = s.trim().parse::<Decimal>() {
                JsonSortKey::Numeric(d)
            } else {
                JsonSortKey::String(s.as_str())
            }
        }
        Some(val @ Value::Array(_)) => JsonSortKey::Array(val.to_string()),
        Some(val @ Value::Object(_)) => JsonSortKey::Object(val.to_string()),
    }
}

fn compare_json_values(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    json_sort_key(a).cmp(&json_sort_key(b))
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

pub(crate) async fn handle_metadata() -> Response {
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
    let guard = read_lock(&ds.products);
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
    let guard = read_lock(&ds.products);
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
    let guard = read_lock(&ds.boms);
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
    let guard = read_lock(&ds.boms);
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
    let guard = read_lock(&ds.sales_orders);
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
    let guard = read_lock(&ds.sales_orders);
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
        encode_odata_key_literal(&created.sales_order)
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
    let guard = read_lock(&ds.purchase_orders);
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
    let guard = read_lock(&ds.purchase_orders);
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
    let guard = read_lock(&ds.material_documents);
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
    let guard = read_lock(&ds.material_documents);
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

fn entity_set_schema_fields(entity_set: &str) -> Option<&'static [&'static str]> {
    match entity_set {
        "A_Product" => Some(&[
            "Product",
            "ProductType",
            "BaseUnit",
            "ProductDescription",
            "GrossWeight",
            "WeightUnit",
            "Plant",
            "MRPType",
            "PlannedDeliveryDurationInDays",
            "SafetyStockQuantity",
            "IsPhantom",
            "to_Plant",
        ]),
        "MaterialBOM" => Some(&[
            "BillOfMaterial",
            "Material",
            "Plant",
            "BillOfMaterialVariantUsage",
            "BillOfMaterialVariant",
            "BOMHeaderQuantityInBaseUnit",
            "BOMHeaderBaseUnit",
            "ValidityStartDate",
            "ValidityEndDate",
            "to_BillOfMaterialItem",
        ]),
        "A_SalesOrder" => Some(&[
            "SalesOrder",
            "SalesOrderType",
            "SalesOrganization",
            "SoldToParty",
            "PurchaseOrderByCustomer",
            "TransactionCurrency",
            "TotalNetAmount",
            "SalesOrderDate",
            "RequestedDeliveryDate",
            "OverallSDProcessStatus",
            "Plant",
            "to_Item",
        ]),
        "PurchaseOrder" => Some(&[
            "PurchaseOrder",
            "CompanyCode",
            "PurchaseOrderType",
            "Supplier",
            "DocumentCurrency",
            "PurchaseOrderDate",
            "TotalNetAmount",
            "Plant",
            "PurchasingProcessingStatus",
            "to_PurchaseOrderItem",
        ]),
        "A_MaterialDocumentHeader" => Some(&[
            "MaterialDocument",
            "MaterialDocumentYear",
            "PostingDate",
            "DocumentDate",
            "GoodsMovementCode",
            "ReferenceDocument",
            "Plant",
            "to_MaterialDocumentItem",
        ]),
        _ => None,
    }
}

pub(crate) fn collection_response<T: Serialize>(
    entity_set: &str,
    items: &[T],
    query: &ODataQuery,
    nav_props: &[&str],
) -> Response {
    if let Err(e) = query.validate_expand_fields(nav_props) {
        return odata_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    if let Some(allowed) = entity_set_schema_fields(entity_set)
        && let Err(e) = query.validate_schema_fields(allowed)
    {
        return odata_error(StatusCode::BAD_REQUEST, e.to_string());
    }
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

pub(crate) fn single_entity_response<T: Serialize>(
    entity_set: &str,
    entity: &T,
    query: &ODataQuery,
    nav_props: &[&str],
) -> Response {
    if let Err(e) = query.validate_expand_fields(nav_props) {
        return odata_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    if let Some(allowed) = entity_set_schema_fields(entity_set)
        && let Err(e) = query.validate_select_fields(allowed)
    {
        return odata_error(StatusCode::BAD_REQUEST, e.to_string());
    }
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

pub(crate) fn encode_odata_key_literal(key: &str) -> String {
    use std::fmt::Write;
    let escaped = key.replace('\'', "''");
    let mut out = String::with_capacity(escaped.len());
    for &b in escaped.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'\'') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn parse_odata_quoted_key(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else {
                // Unescaped single quote inside quoted string literal.
                return None;
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

pub(crate) fn parse_entity_key(segment: &str, entity_set: &str) -> Option<String> {
    let rest = segment.strip_prefix(entity_set)?;
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    if inner.is_empty() {
        return None;
    }
    // Support both A_Product('A=B') and A_Product(Product='A=B'):
    // check quoted positional keys BEFORE splitting on '=' so '=' inside quotes is preserved!
    if inner.starts_with('\'') {
        return parse_odata_quoted_key(inner);
    }
    let key_part = if let Some((lhs, rhs)) = inner.split_once('=') {
        if lhs.trim().is_empty() {
            return None;
        }
        rhs.trim()
    } else {
        inner
    };
    if key_part.starts_with('\'') {
        parse_odata_quoted_key(key_part)
    } else if !key_part.is_empty() {
        Some(key_part.to_string())
    } else {
        None
    }
}

pub(crate) fn odata_json_headers() -> HeaderMap {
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

pub(crate) fn odata_error(status: StatusCode, message: String) -> Response {
    let payload = json!({
        "error": {
            "code": status.as_u16().to_string(),
            "message": message,
        }
    });
    (status, odata_json_headers(), Json(payload)).into_response()
}
