//! Live CQRS-Backed SAP S/4HANA OData v4 Provider & Router (`live_odata_router`).
//!
//! Eliminates static boot-time split-brain between REST `/api/*`, `MasterStore`, `TenantDb`
//! CQRS projections, `MD04`, and OData v4:
//! - Every `GET` reads live from [`TenantDb`] (CQRS `events` / `proj_documents` + `MasterStore`).
//! - `POST A_SalesOrder` atomically persists both `so.created` (into `TenantDb` so `/api/sales/orders`,
//!   `SalesOrder::replay_from_store`, and `MD04` see it immediately) AND `SalesOrderRecord` (into
//!   `MasterStore` so `/api/v2/master/sales_order` sees it immediately).
//! - Reuses 100% of the recursive-descent `$metadata`, `$filter`, `$orderby`, `$top`, `$skip`,
//!   `$select`, `$count`, and `$expand` engine from [`crate::odata`].

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde_json::Value;

use bomcad_erp_core::{
    CompanyCode, CustomerId, EventEnvelope, EventFilter, EventStore, PartId, PlantId, Unit,
};
use bomcad_master::{
    BomRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore, MrpType,
    PurchaseOrderRecord, SalesOrderLineRecord, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus, SpecialProcurement,
};
use bomcad_platform_db::{DocumentRow, TenantDb};
use bomcad_procure::PurchaseOrder;
use bomcad_sales::{SalesOrder, SalesOrderLine, SalesOrderStatus};

use crate::error::{WireError, WireResult};
use crate::odata::{
    CreateSalesOrderRequest, MaterialBomEntity, MaterialBomItemEntity,
    MaterialDocumentHeaderEntity, MaterialDocumentItemEntity, ODATA_BASE_PATH, ODataDataset,
    ODataQuery, ProductEntity, ProductPlantEntity, PurchaseOrderEntity, PurchaseOrderItemEntity,
    SalesOrderEntity, SalesOrderItemEntity, collection_response, encode_odata_key_literal,
    handle_metadata, odata_error, odata_json_headers, parse_entity_key, single_entity_response,
    validate_create_sales_order_request,
};

/// Live backing data provider for [`live_odata_router`] across all 5 SAP S/4HANA OData v4 services.
pub trait LiveODataProvider: Send + Sync {
    fn list_products(&self) -> WireResult<Vec<ProductEntity>>;
    fn list_boms(&self) -> WireResult<Vec<MaterialBomEntity>>;
    fn list_sales_orders(&self) -> WireResult<Vec<SalesOrderEntity>>;
    fn create_sales_order(&self, req: CreateSalesOrderRequest) -> WireResult<SalesOrderEntity>;
    fn list_purchase_orders(&self) -> WireResult<Vec<PurchaseOrderEntity>>;
    fn list_material_documents(&self) -> WireResult<Vec<MaterialDocumentHeaderEntity>>;
}

impl LiveODataProvider for ODataDataset {
    fn list_products(&self) -> WireResult<Vec<ProductEntity>> {
        Ok(self.snapshot_products())
    }

    fn list_boms(&self) -> WireResult<Vec<MaterialBomEntity>> {
        Ok(self.snapshot_boms())
    }

    fn list_sales_orders(&self) -> WireResult<Vec<SalesOrderEntity>> {
        Ok(self.snapshot_sales_orders())
    }

    fn create_sales_order(&self, req: CreateSalesOrderRequest) -> WireResult<SalesOrderEntity> {
        ODataDataset::create_sales_order(self, req)
    }

    fn list_purchase_orders(&self) -> WireResult<Vec<PurchaseOrderEntity>> {
        Ok(self.snapshot_purchase_orders())
    }

    fn list_material_documents(&self) -> WireResult<Vec<MaterialDocumentHeaderEntity>> {
        Ok(self.snapshot_material_documents())
    }
}

/// Live CQRS + `MasterStore` OData v4 provider backed directly by [`TenantDb`].
pub struct TenantDbODataProvider {
    db: Arc<TenantDb>,
    company_filter: Option<CompanyCode>,
    default_plant: Option<PlantId>,
    actor_id: String,
    writer_id: String,
}

impl TenantDbODataProvider {
    /// Creates a live OData v4 provider over `db`, ensuring `MasterStore` schema tables exist.
    pub fn new(db: Arc<TenantDb>) -> WireResult<Self> {
        db.with_writer_tx(|tx| MasterStore::init_schema(tx))?;
        Ok(Self {
            db,
            company_filter: None,
            default_plant: None,
            actor_id: "odata-v4".to_string(),
            writer_id: "odata-v4".to_string(),
        })
    }

    /// Scopes all reads and writes to a single legal entity / company code (e.g. `"US01"`).
    pub fn with_company(mut self, company: impl Into<CompanyCode>) -> Self {
        self.company_filter = Some(company.into());
        self
    }

    /// Sets the fallback plant used when a `POST A_SalesOrder` omits `Plant`.
    pub fn with_default_plant(mut self, plant: impl Into<PlantId>) -> Self {
        self.default_plant = Some(plant.into());
        self
    }

    /// Overrides the actor and writer IDs stamped onto appended `so.created` events.
    pub fn with_actor(
        mut self,
        actor_id: impl Into<String>,
        writer_id: impl Into<String>,
    ) -> Self {
        self.actor_id = actor_id.into();
        self.writer_id = writer_id.into();
        self
    }

    pub fn db(&self) -> &Arc<TenantDb> {
        &self.db
    }

    fn list_all_master<T: MasterEntity>(&self) -> WireResult<Vec<T>> {
        let company = self.company_filter.as_ref().map(|c| c.as_str().to_string());
        self.db
            .with_reader(|conn| {
                let mut out = Vec::new();
                let mut offset = 0usize;
                let limit = 1_000usize;
                loop {
                    let page = MasterStore::list::<T>(
                        conn,
                        &ListQuery {
                            company: company.clone(),
                            include_archived: false,
                            limit: Some(limit),
                            offset,
                            ..Default::default()
                        },
                    )?;
                    let fetched = page.items.len();
                    out.extend(page.items.into_iter().map(|e| e.data));
                    offset += fetched;
                    if fetched < limit || (offset as u64) >= page.total {
                        break;
                    }
                }
                Ok(out)
            })
            .map_err(WireError::from)
    }

    fn target_companies(&self) -> WireResult<Vec<CompanyCode>> {
        if let Some(co) = &self.company_filter {
            return Ok(vec![co.clone()]);
        }
        Ok(self.db.known_companies()?)
    }
}

impl LiveODataProvider for TenantDbODataProvider {
    fn list_products(&self) -> WireResult<Vec<ProductEntity>> {
        let items = self.list_all_master::<ItemRecord>()?;
        let default_plant = self
            .default_plant
            .as_ref()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();

        Ok(items
            .into_iter()
            .map(|item| item_record_to_product_entity(item, &default_plant))
            .collect())
    }

    fn list_boms(&self) -> WireResult<Vec<MaterialBomEntity>> {
        let boms = self.list_all_master::<BomRecord>()?;
        Ok(boms.into_iter().map(bom_record_to_entity).collect())
    }

    fn list_sales_orders(&self) -> WireResult<Vec<SalesOrderEntity>> {
        let mut by_id: BTreeMap<String, SalesOrderEntity> = BTreeMap::new();

        // 1. Live MasterStore SalesOrderRecords (/api/v2/master/sales_order)
        for rec in self.list_all_master::<SalesOrderRecord>()? {
            let entity = master_so_record_to_entity(rec);
            by_id.insert(entity.sales_order.clone(), entity);
        }

        // 2. Live CQRS EventStore `so.*` aggregates (/api/sales/orders, POST A_SalesOrder, MD04)
        let so_events = self.db.query(&EventFilter {
            company: self.company_filter.clone(),
            aggregate_type: Some("so".to_string()),
            ..Default::default()
        })?;
        let mut so_keys: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
        for ev in &so_events {
            so_keys.insert((ev.company.clone(), ev.aggregate_id.clone()));
        }
        for (company, so_id) in so_keys {
            if let Ok(so) =
                SalesOrder::replay_from_store_for_company(self.db.as_ref(), &company, &so_id)
            {
                let entity = bomcad_sales_order_to_entity(&so);
                by_id.insert(entity.sales_order.clone(), entity);
            }
        }

        // 3. Fallback for lightweight `so` rows in `proj_documents`
        for company in self.target_companies()? {
            for doc in self.db.query_documents(&company, Some("so"), None)? {
                by_id
                    .entry(doc.doc_id.clone())
                    .or_insert_with(|| doc_row_to_sales_order_entity(&doc));
            }
        }

        Ok(by_id.into_values().collect())
    }

    fn create_sales_order(&self, req: CreateSalesOrderRequest) -> WireResult<SalesOrderEntity> {
        let validated = validate_create_sales_order_request(req)?;

        if let Some(ref allowed_co) = self.company_filter
            && allowed_co.as_str() != validated.sales_organization
        {
            return Err(WireError::ODataValidation(format!(
                "SalesOrganization '{}' does not match scoped company '{}'",
                validated.sales_organization, allowed_co
            )));
        }

        let company = CompanyCode::new(&validated.sales_organization);
        let plant_str = if !validated.plant.is_empty() {
            validated.plant.clone()
        } else if let Some(ref def) = self.default_plant {
            def.as_str().to_string()
        } else {
            format!("{}-01", company.as_str())
        };
        let plant = PlantId::new(&plant_str);
        let order_date = validated
            .sales_order_date
            .unwrap_or_else(|| Utc::now().date_naive());
        let requested_delivery_date = validated.requested_delivery_date.unwrap_or(order_date);

        let so_id_exists = |candidate: &str| -> WireResult<bool> {
            let in_master = self.db.with_reader(|conn| {
                Ok(MasterStore::get::<SalesOrderRecord>(conn, candidate)?.is_some())
            })?;
            if in_master {
                return Ok(true);
            }
            let evs = self.db.query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("so".to_string()),
                aggregate_id: Some(candidate.to_string()),
                ..Default::default()
            })?;
            Ok(!evs.is_empty())
        };

        let so_id = match validated.explicit_sales_order {
            Some(explicit) => {
                if so_id_exists(&explicit)? {
                    return Err(WireError::ODataValidation(format!(
                        "SalesOrder '{explicit}' already exists"
                    )));
                }
                explicit
            }
            None => loop {
                let seq = self.db.next_sequence("ODATA-SO")?;
                let candidate = format!("SO-{seq:06}");
                if !so_id_exists(&candidate)? {
                    break candidate;
                }
            },
        };

        let mut so_lines = Vec::with_capacity(validated.items.len());
        let mut master_lines = Vec::with_capacity(validated.items.len());
        let mut odata_items = Vec::with_capacity(validated.items.len());

        for (idx, it) in validated.items.into_iter().enumerate() {
            let line_no = it
                .sales_order_item
                .parse::<u32>()
                .ok()
                .filter(|&n| n > 0)
                .unwrap_or(((idx + 1) * 10) as u32);
            let unit = Unit::parse(&it.requested_quantity_unit).unwrap_or(Unit::Ea);
            let line_plant_str = if it.production_plant.is_empty() {
                plant_str.clone()
            } else {
                it.production_plant.clone()
            };
            let description = if it.item_text.trim().is_empty() {
                it.material.clone()
            } else {
                it.item_text.clone()
            };

            so_lines.push(SalesOrderLine {
                line_no,
                part_id: PartId::new(&it.material),
                description: description.clone(),
                ordered_qty: it.requested_quantity,
                allocated_qty: Decimal::ZERO,
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                list_unit_price: it.unit_price,
                discount_pct: Decimal::ZERO,
                net_unit_price: it.unit_price,
                line_total: it.net_amount,
                commodity_code: None,
                wbs_id: None,
                source_plant: Some(PlantId::new(&line_plant_str)),
                fulfillment_path: None,
                promised_date: Some(requested_delivery_date),
            });

            master_lines.push(SalesOrderLineRecord {
                line_no,
                item_id: PartId::new(&it.material),
                description,
                qty_ordered: it.requested_quantity,
                qty_shipped: Decimal::ZERO,
                unit,
                unit_price: it.unit_price,
                requested_date: Some(requested_delivery_date),
                wbs_id: None,
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            });

            odata_items.push(SalesOrderItemEntity {
                sales_order: so_id.clone(),
                sales_order_item: it.sales_order_item,
                material: it.material,
                item_text: it.item_text,
                requested_quantity: it.requested_quantity,
                requested_quantity_unit: it.requested_quantity_unit,
                net_amount: it.net_amount,
                production_plant: line_plant_str,
            });
        }

        let customer_po = if validated.purchase_order_by_customer.is_empty() {
            None
        } else {
            Some(validated.purchase_order_by_customer.clone())
        };

        let canonical_so = SalesOrder {
            id: so_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            customer_id: CustomerId::new(&validated.sold_to_party),
            quote_id: None,
            customer_po: customer_po.clone(),
            currency: validated.currency,
            functional_currency: validated.currency,
            fx_rate_to_functional: Decimal::ONE,
            order_date,
            requested_delivery_date,
            promised_delivery_date: Some(requested_delivery_date),
            status: SalesOrderStatus::Created,
            lines: so_lines,
            subtotal: validated.total_net_amount,
            shipments: Vec::new(),
            invoice_ids: Vec::new(),
            partner_company: None,
            created_by: self.actor_id.clone(),
            created_at: Utc::now(),
        };

        let master_record = SalesOrderRecord {
            id: so_id.clone(),
            company: company.clone(),
            plant_id: plant.clone(),
            customer_id: CustomerId::new(&validated.sold_to_party),
            customer_po,
            order_date,
            requested_date: Some(requested_delivery_date),
            currency: validated.currency,
            payment_terms_days: 30,
            bill_to: None,
            ship_to: None,
            status: MasterSalesOrderStatus::Confirmed,
            lines: master_lines,
            delivery_block: None,
            billing_block: None,
            credit_status: None,
            partners: None,
            notes: Vec::new(),
        };

        // Persist into MasterStore first (enforcing unique primary key) and emit canonical `so.created`
        // event into TenantDb (updating `events` + `proj_documents` atomically for /api/sales/orders & MD04).
        self.db
            .with_writer_tx(|tx| MasterStore::create(tx, &master_record).map(|_| ()))?;

        let mut payload = serde_json::to_value(&canonical_so)?;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "total_amount".to_string(),
                Value::String(validated.total_net_amount.to_string()),
            );
            obj.insert(
                "sales_order_type".to_string(),
                Value::String(validated.sales_order_type.clone()),
            );
        }
        let env = EventEnvelope::new(
            company,
            Some(plant),
            &self.actor_id,
            &self.writer_id,
            "so",
            &so_id,
            "so.created",
            payload,
        );
        self.db.append(&[env])?;

        Ok(SalesOrderEntity {
            sales_order: so_id,
            sales_order_type: validated.sales_order_type,
            sales_organization: validated.sales_organization,
            sold_to_party: validated.sold_to_party,
            purchase_order_by_customer: validated.purchase_order_by_customer,
            transaction_currency: validated.currency.as_str().to_string(),
            total_net_amount: validated.total_net_amount,
            sales_order_date: Some(order_date),
            requested_delivery_date: Some(requested_delivery_date),
            overall_status: "A".to_string(),
            plant: plant_str,
            to_item: odata_items,
        })
    }

    fn list_purchase_orders(&self) -> WireResult<Vec<PurchaseOrderEntity>> {
        let mut by_id: BTreeMap<String, PurchaseOrderEntity> = BTreeMap::new();

        // 1. Live MasterStore PurchaseOrderRecords (/api/v2/master/purchase_order)
        for rec in self.list_all_master::<PurchaseOrderRecord>()? {
            let entity = master_po_record_to_entity(rec);
            by_id.insert(entity.purchase_order.clone(), entity);
        }

        // 2. Live CQRS EventStore `po.*` aggregates (POST /api/procure/orders, PurchaseOrder::draft/approve/receive)
        let po_events = self.db.query(&EventFilter {
            company: self.company_filter.clone(),
            aggregate_type: Some("po".to_string()),
            ..Default::default()
        })?;
        let mut po_keys: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
        for ev in &po_events {
            po_keys.insert((ev.company.clone(), ev.aggregate_id.clone()));
        }
        for (company, po_id) in po_keys {
            if let Ok(po) =
                PurchaseOrder::replay_from_store_for_company(self.db.as_ref(), &company, &po_id)
            {
                let entity = bomcad_purchase_order_to_entity(&po);
                by_id.insert(entity.purchase_order.clone(), entity);
            }
        }

        // 3. Fallback for lightweight `po` rows in `proj_documents` (e.g. `books.po_created`)
        for company in self.target_companies()? {
            for doc in self.db.query_documents(&company, Some("po"), None)? {
                by_id
                    .entry(doc.doc_id.clone())
                    .or_insert_with(|| doc_row_to_purchase_order_entity(&doc));
            }
        }

        Ok(by_id.into_values().collect())
    }

    fn list_material_documents(&self) -> WireResult<Vec<MaterialDocumentHeaderEntity>> {
        let mut by_id: BTreeMap<String, MaterialDocumentHeaderEntity> = BTreeMap::new();

        // 1. Live MATDOC `stock.*` events (MIGO 101, 261, 601, 301, 311, 551, 701/702, reversals)
        let stock_events = self.db.query(&EventFilter {
            company: self.company_filter.clone(),
            aggregate_type: Some("stock".to_string()),
            ..Default::default()
        })?;
        for ev in &stock_events {
            if !ev.event_type.starts_with("stock.") {
                continue;
            }
            if let Some(doc) = stock_event_to_material_doc(ev) {
                by_id.insert(doc.material_document.clone(), doc);
            }
        }

        // 2. Fallback for `books.po_received` receipt documents materialized in `proj_documents`
        for company in self.target_companies()? {
            for doc in self.db.query_documents(&company, Some("receipt"), None)? {
                by_id
                    .entry(doc.doc_id.clone())
                    .or_insert_with(|| receipt_doc_to_material_doc(&doc));
            }
        }

        Ok(by_id.into_values().collect())
    }
}

// ============================================================================
// Live Mountable Axum Router
// ============================================================================

/// Builds a live, mountable Axum [`Router`] exposing all 5 SAP S/4HANA OData v4 services + `$metadata`
/// backed dynamically by any [`LiveODataProvider`] (e.g. [`TenantDbODataProvider`]).
pub fn live_odata_router(provider: Arc<dyn LiveODataProvider>) -> Router {
    Router::new()
        .route("/sap/opu/odata4/bomcad/$metadata", get(handle_metadata))
        .route(
            "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product",
            get(live_list_products),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/{segment}",
            get(live_get_product_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM",
            get(live_list_boms),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/{segment}",
            get(live_get_bom_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
            get(live_list_sales_orders).post(live_create_sales_order),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/{segment}",
            get(live_get_sales_order_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder",
            get(live_list_purchase_orders),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/{segment}",
            get(live_get_purchase_order_by_key),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader",
            get(live_list_material_docs),
        )
        .route(
            "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/{segment}",
            get(live_get_material_doc_by_key),
        )
        .with_state(provider)
}

/// Dispatches a live OData v4 request directly against `provider` without constructing an inner
/// Axum router. Accepts both full `/sap/opu/odata4/bomcad/...` paths and short service-relative
/// paths such as `API_SALES_ORDER_SRV/A_SalesOrder` or `$metadata`.
pub async fn dispatch_live_odata(
    provider: &dyn LiveODataProvider,
    method: &Method,
    rel_path: &str,
    raw_query: &str,
    body: &[u8],
) -> Response {
    let trimmed = rel_path.trim().trim_start_matches('/');
    let stripped = trimmed
        .strip_prefix("sap/opu/odata4/bomcad/")
        .or_else(|| trimmed.strip_prefix("sap/opu/odata4/bomcad"))
        .unwrap_or(trimmed)
        .trim_start_matches('/');

    if stripped == "$metadata" {
        return if *method == Method::GET {
            handle_metadata().await
        } else {
            odata_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "only GET is allowed on $metadata".into(),
            )
        };
    }

    let Some((service, segment)) = stripped.split_once('/') else {
        return odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData resource path '{stripped}'"),
        );
    };

    if *method == Method::POST {
        if service == "API_SALES_ORDER_SRV" && segment == "A_SalesOrder" {
            let req: CreateSalesOrderRequest = match serde_json::from_slice(body) {
                Ok(v) => v,
                Err(e) => {
                    return odata_error(
                        StatusCode::BAD_REQUEST,
                        format!("invalid OData A_SalesOrder payload: {e}"),
                    );
                }
            };
            let created = match provider.create_sales_order(req) {
                Ok(c) => c,
                Err(e) => return provider_error_response(e),
            };
            let mut obj = match serde_json::to_value(&created) {
                Ok(Value::Object(m)) => m,
                _ => {
                    return odata_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "serialization error".into(),
                    );
                }
            };
            obj.insert(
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
            return (StatusCode::CREATED, headers, Json(Value::Object(obj))).into_response();
        }
        return odata_error(
            StatusCode::METHOD_NOT_ALLOWED,
            format!("POST is not supported on OData path '{stripped}'"),
        );
    }

    if *method != Method::GET {
        return odata_error(
            StatusCode::METHOD_NOT_ALLOWED,
            format!("method {method} is not supported on OData endpoint"),
        );
    }

    let query = match ODataQuery::parse(raw_query) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };

    match (service, segment) {
        ("API_PRODUCT_SRV", "A_Product") => match provider.list_products() {
            Ok(items) => collection_response("A_Product", &items, &query, &["to_Plant"]),
            Err(e) => provider_error_response(e),
        },
        ("API_PRODUCT_SRV", seg) => {
            let Some(key) = parse_entity_key(seg, "A_Product") else {
                return odata_error(
                    StatusCode::NOT_FOUND,
                    format!("unknown OData resource segment '{seg}'"),
                );
            };
            match provider.list_products() {
                Ok(items) => match items.iter().find(|p| p.product == key) {
                    Some(entity) => single_entity_response("A_Product", entity, &query, &["to_Plant"]),
                    None => odata_error(StatusCode::NOT_FOUND, format!("A_Product('{key}') not found")),
                },
                Err(e) => provider_error_response(e),
            }
        }
        ("API_BILL_OF_MATERIAL_SRV", "MaterialBOM") => match provider.list_boms() {
            Ok(items) => collection_response("MaterialBOM", &items, &query, &["to_BillOfMaterialItem"]),
            Err(e) => provider_error_response(e),
        },
        ("API_BILL_OF_MATERIAL_SRV", seg) => {
            let Some(key) = parse_entity_key(seg, "MaterialBOM") else {
                return odata_error(
                    StatusCode::NOT_FOUND,
                    format!("unknown OData resource segment '{seg}'"),
                );
            };
            match provider.list_boms() {
                Ok(items) => match items.iter().find(|b| b.bill_of_material == key) {
                    Some(entity) => {
                        single_entity_response("MaterialBOM", entity, &query, &["to_BillOfMaterialItem"])
                    }
                    None => {
                        odata_error(StatusCode::NOT_FOUND, format!("MaterialBOM('{key}') not found"))
                    }
                },
                Err(e) => provider_error_response(e),
            }
        }
        ("API_SALES_ORDER_SRV", "A_SalesOrder") => match provider.list_sales_orders() {
            Ok(items) => collection_response("A_SalesOrder", &items, &query, &["to_Item"]),
            Err(e) => provider_error_response(e),
        },
        ("API_SALES_ORDER_SRV", seg) => {
            let Some(key) = parse_entity_key(seg, "A_SalesOrder") else {
                return odata_error(
                    StatusCode::NOT_FOUND,
                    format!("unknown OData resource segment '{seg}'"),
                );
            };
            match provider.list_sales_orders() {
                Ok(items) => match items.iter().find(|o| o.sales_order == key) {
                    Some(entity) => single_entity_response("A_SalesOrder", entity, &query, &["to_Item"]),
                    None => {
                        odata_error(StatusCode::NOT_FOUND, format!("A_SalesOrder('{key}') not found"))
                    }
                },
                Err(e) => provider_error_response(e),
            }
        }
        ("API_PURCHASEORDER_PROCESS_SRV", "PurchaseOrder") => match provider.list_purchase_orders() {
            Ok(items) => collection_response("PurchaseOrder", &items, &query, &["to_PurchaseOrderItem"]),
            Err(e) => provider_error_response(e),
        },
        ("API_PURCHASEORDER_PROCESS_SRV", seg) => {
            let Some(key) = parse_entity_key(seg, "PurchaseOrder") else {
                return odata_error(
                    StatusCode::NOT_FOUND,
                    format!("unknown OData resource segment '{seg}'"),
                );
            };
            match provider.list_purchase_orders() {
                Ok(items) => match items.iter().find(|p| p.purchase_order == key) {
                    Some(entity) => {
                        single_entity_response("PurchaseOrder", entity, &query, &["to_PurchaseOrderItem"])
                    }
                    None => {
                        odata_error(StatusCode::NOT_FOUND, format!("PurchaseOrder('{key}') not found"))
                    }
                },
                Err(e) => provider_error_response(e),
            }
        }
        ("API_MATERIAL_DOCUMENT_SRV", "A_MaterialDocumentHeader") => {
            match provider.list_material_documents() {
                Ok(items) => collection_response(
                    "A_MaterialDocumentHeader",
                    &items,
                    &query,
                    &["to_MaterialDocumentItem"],
                ),
                Err(e) => provider_error_response(e),
            }
        }
        ("API_MATERIAL_DOCUMENT_SRV", seg) => {
            let Some(key) = parse_entity_key(seg, "A_MaterialDocumentHeader") else {
                return odata_error(
                    StatusCode::NOT_FOUND,
                    format!("unknown OData resource segment '{seg}'"),
                );
            };
            match provider.list_material_documents() {
                Ok(items) => match items.iter().find(|d| d.material_document == key) {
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
                },
                Err(e) => provider_error_response(e),
            }
        }
        _ => odata_error(
            StatusCode::NOT_FOUND,
            format!("unknown OData service or entity '{stripped}'"),
        ),
    }
}

fn provider_error_response(err: WireError) -> Response {
    let status = match &err {
        WireError::ODataValidation(_) | WireError::ODataQuery(_) => StatusCode::BAD_REQUEST,
        WireError::ODataNotFound(_) => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    odata_error(status, err.to_string())
}

async fn live_list_products(
    State(provider): State<Arc<dyn LiveODataProvider>>,
    uri: Uri,
) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let items = match provider.list_products() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    collection_response("A_Product", &items, &query, &["to_Plant"])
}

async fn live_get_product_by_key(
    State(provider): State<Arc<dyn LiveODataProvider>>,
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
    let items = match provider.list_products() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    match items.iter().find(|p| p.product == key) {
        Some(entity) => single_entity_response("A_Product", entity, &query, &["to_Plant"]),
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("A_Product('{key}') not found"),
        ),
    }
}

async fn live_list_boms(State(provider): State<Arc<dyn LiveODataProvider>>, uri: Uri) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let items = match provider.list_boms() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    collection_response("MaterialBOM", &items, &query, &["to_BillOfMaterialItem"])
}

async fn live_get_bom_by_key(
    State(provider): State<Arc<dyn LiveODataProvider>>,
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
    let items = match provider.list_boms() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    match items.iter().find(|b| b.bill_of_material == key) {
        Some(entity) => {
            single_entity_response("MaterialBOM", entity, &query, &["to_BillOfMaterialItem"])
        }
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("MaterialBOM('{key}') not found"),
        ),
    }
}

async fn live_list_sales_orders(
    State(provider): State<Arc<dyn LiveODataProvider>>,
    uri: Uri,
) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let items = match provider.list_sales_orders() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    collection_response("A_SalesOrder", &items, &query, &["to_Item"])
}

async fn live_get_sales_order_by_key(
    State(provider): State<Arc<dyn LiveODataProvider>>,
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
    let items = match provider.list_sales_orders() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    match items.iter().find(|o| o.sales_order == key) {
        Some(entity) => single_entity_response("A_SalesOrder", entity, &query, &["to_Item"]),
        None => odata_error(
            StatusCode::NOT_FOUND,
            format!("A_SalesOrder('{key}') not found"),
        ),
    }
}

async fn live_create_sales_order(
    State(provider): State<Arc<dyn LiveODataProvider>>,
    Json(req): Json<CreateSalesOrderRequest>,
) -> Response {
    let created = match provider.create_sales_order(req) {
        Ok(c) => c,
        Err(e) => return provider_error_response(e),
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

async fn live_list_purchase_orders(
    State(provider): State<Arc<dyn LiveODataProvider>>,
    uri: Uri,
) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let items = match provider.list_purchase_orders() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    collection_response(
        "PurchaseOrder",
        &items,
        &query,
        &["to_PurchaseOrderItem"],
    )
}

async fn live_get_purchase_order_by_key(
    State(provider): State<Arc<dyn LiveODataProvider>>,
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
    let items = match provider.list_purchase_orders() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    match items.iter().find(|p| p.purchase_order == key) {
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

async fn live_list_material_docs(
    State(provider): State<Arc<dyn LiveODataProvider>>,
    uri: Uri,
) -> Response {
    let query = match ODataQuery::parse(uri.query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => return odata_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let items = match provider.list_material_documents() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    collection_response(
        "A_MaterialDocumentHeader",
        &items,
        &query,
        &["to_MaterialDocumentItem"],
    )
}

async fn live_get_material_doc_by_key(
    State(provider): State<Arc<dyn LiveODataProvider>>,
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
    let items = match provider.list_material_documents() {
        Ok(v) => v,
        Err(e) => return provider_error_response(e),
    };
    match items.iter().find(|d| d.material_document == key) {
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

// ============================================================================
// Domain -> S/4HANA OData v4 Entity Mappers
// ============================================================================

fn item_record_to_product_entity(item: ItemRecord, default_plant: &str) -> ProductEntity {
    let product_type = match item.kind {
        ItemKind::Manufactured => "FERT",
        ItemKind::Purchased | ItemKind::RawBarStock => "ROH",
        ItemKind::Phantom => "HALB",
        ItemKind::Service | ItemKind::NonInventory => "DIEN",
    };
    let proc_type = match item.kind {
        ItemKind::Manufactured | ItemKind::Phantom => "E",
        ItemKind::Purchased | ItemKind::RawBarStock => "F",
        ItemKind::Service | ItemKind::NonInventory => "X",
    };

    let mut to_plant: Vec<ProductPlantEntity> = item
        .plant_mrp
        .iter()
        .map(|(plant, mrp)| {
            let mrp_type = match mrp.mrp_type {
                MrpType::PD => "PD",
                MrpType::VB => "VB",
                MrpType::ND => "ND",
            };
            let sobsl = match mrp.special_procurement {
                SpecialProcurement::None => "",
                SpecialProcurement::Subcontract30 => "30",
                SpecialProcurement::StoTransfer40 => "40",
                SpecialProcurement::Phantom50 => "50",
            };
            let is_phantom =
                item.kind == ItemKind::Phantom || mrp.special_procurement == SpecialProcurement::Phantom50;
            ProductPlantEntity {
                product: item.id.as_str().to_string(),
                plant: plant.clone(),
                mrp_type: mrp_type.to_string(),
                planned_delivery_days: mrp.lead_time_days,
                safety_stock_qty: mrp.safety_stock,
                procurement_type: proc_type.to_string(),
                special_procurement_type: sobsl.to_string(),
                is_phantom,
            }
        })
        .collect();

    if to_plant.is_empty() && !default_plant.is_empty() {
        to_plant.push(ProductPlantEntity {
            product: item.id.as_str().to_string(),
            plant: default_plant.to_string(),
            mrp_type: "PD".to_string(),
            planned_delivery_days: 0,
            safety_stock_qty: Decimal::ZERO,
            procurement_type: proc_type.to_string(),
            special_procurement_type: if item.kind == ItemKind::Phantom {
                "50".to_string()
            } else {
                String::new()
            },
            is_phantom: item.kind == ItemKind::Phantom,
        });
    }

    let primary = to_plant.first();
    let description = if !item.name.trim().is_empty() {
        item.name
    } else {
        item.description
    };

    ProductEntity {
        product: item.id.as_str().to_string(),
        product_type: product_type.to_string(),
        base_unit: item.base_unit.un_cefact_code().to_string(),
        product_description: description,
        gross_weight: Decimal::ZERO,
        weight_unit: "KG".to_string(),
        plant: primary.map(|p| p.plant.clone()).unwrap_or_default(),
        mrp_type: primary
            .map(|p| p.mrp_type.clone())
            .unwrap_or_else(|| "PD".to_string()),
        planned_delivery_days: primary.map(|p| p.planned_delivery_days).unwrap_or(0),
        safety_stock_qty: primary
            .map(|p| p.safety_stock_qty)
            .unwrap_or(Decimal::ZERO),
        is_phantom: item.kind == ItemKind::Phantom || to_plant.iter().any(|p| p.is_phantom),
        to_plant,
    }
}

fn bom_record_to_entity(bom: BomRecord) -> MaterialBomEntity {
    let items: Vec<MaterialBomItemEntity> = bom
        .lines
        .iter()
        .enumerate()
        .map(|(i, line)| MaterialBomItemEntity {
            bill_of_material: bom.id.clone(),
            item_node_number: format!("{:08}", i + 1),
            item_number: format!("{:04}", (i + 1) * 10),
            component: line.component_item_id.as_str().to_string(),
            quantity: line.qty_per,
            unit: line.unit.un_cefact_code().to_string(),
            is_phantom_item: line.is_phantom,
            validity_start_date: bom.valid_from,
            validity_end_date: bom.valid_to,
        })
        .collect();
    MaterialBomEntity {
        bill_of_material: bom.id,
        material: bom.parent_item_id.as_str().to_string(),
        plant: bom.plant_id.as_str().to_string(),
        bom_usage: "1".to_string(),
        bom_variant: if bom.alt_bom.trim().is_empty() {
            "01".to_string()
        } else {
            bom.alt_bom
        },
        header_base_qty: bom.base_qty,
        header_base_unit: "EA".to_string(),
        validity_start_date: bom.valid_from,
        validity_end_date: bom.valid_to,
        to_bill_of_material_item: items,
    }
}

fn master_so_record_to_entity(rec: SalesOrderRecord) -> SalesOrderEntity {
    let dp = rec.currency.minor_units();
    let mut total_net = Decimal::ZERO;
    let items: Vec<SalesOrderItemEntity> = rec
        .lines
        .iter()
        .map(|l| {
            let net = (l.qty_ordered * l.unit_price).round_dp(dp);
            total_net += net;
            SalesOrderItemEntity {
                sales_order: rec.id.clone(),
                sales_order_item: format!("{:06}", l.line_no),
                material: l.item_id.as_str().to_string(),
                item_text: l.description.clone(),
                requested_quantity: l.qty_ordered,
                requested_quantity_unit: l.unit.un_cefact_code().to_string(),
                net_amount: net,
                production_plant: rec.plant_id.as_str().to_string(),
            }
        })
        .collect();
    SalesOrderEntity {
        sales_order: rec.id,
        sales_order_type: "OR".to_string(),
        sales_organization: rec.company.as_str().to_string(),
        sold_to_party: rec.customer_id.as_str().to_string(),
        purchase_order_by_customer: rec.customer_po.unwrap_or_default(),
        transaction_currency: rec.currency.as_str().to_string(),
        total_net_amount: total_net.round_dp(dp),
        sales_order_date: Some(rec.order_date),
        requested_delivery_date: rec.requested_date,
        overall_status: rec.status.as_str().to_string(),
        plant: rec.plant_id.as_str().to_string(),
        to_item: items,
    }
}

fn bomcad_sales_order_to_entity(so: &SalesOrder) -> SalesOrderEntity {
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
    SalesOrderEntity {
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
    }
}

fn doc_row_to_sales_order_entity(doc: &DocumentRow) -> SalesOrderEntity {
    let payload: Value = serde_json::from_str(&doc.payload_json).unwrap_or(Value::Null);
    let total = Decimal::from_str(doc.total_str.trim()).unwrap_or(Decimal::ZERO);
    let plant = payload
        .get("plant")
        .or_else(|| payload.get("plant_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let customer_po = payload
        .get("customer_po")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    SalesOrderEntity {
        sales_order: doc.doc_id.clone(),
        sales_order_type: "OR".to_string(),
        sales_organization: doc.company.as_str().to_string(),
        sold_to_party: doc.party_id.clone().unwrap_or_default(),
        purchase_order_by_customer: customer_po,
        transaction_currency: doc.currency.clone(),
        total_net_amount: total,
        sales_order_date: doc.doc_date.as_deref().and_then(parse_ymd_opt),
        requested_delivery_date: doc.due_date.as_deref().and_then(parse_ymd_opt),
        overall_status: doc.status.clone(),
        plant,
        to_item: Vec::new(),
    }
}

fn master_po_record_to_entity(rec: PurchaseOrderRecord) -> PurchaseOrderEntity {
    let dp = rec.currency.minor_units();
    let mut total_net = Decimal::ZERO;
    let items: Vec<PurchaseOrderItemEntity> = rec
        .lines
        .iter()
        .map(|l| {
            let line_ext = (l.qty_ordered * l.unit_cost).round_dp(dp);
            total_net += line_ext;
            PurchaseOrderItemEntity {
                purchase_order: rec.id.clone(),
                purchase_order_item: format!("{:05}", l.line_no),
                material: l.item_id.as_str().to_string(),
                item_text: l.description.clone(),
                order_quantity: l.qty_ordered,
                quantity_unit: l.unit.un_cefact_code().to_string(),
                net_price_amount: l.unit_cost,
                plant: rec.plant_id.as_str().to_string(),
                account_assignment_category: String::new(),
                wbs_element: String::new(),
            }
        })
        .collect();
    PurchaseOrderEntity {
        purchase_order: rec.id,
        company_code: rec.company.as_str().to_string(),
        purchase_order_type: if rec.is_subcontract {
            "LB".to_string()
        } else {
            "NB".to_string()
        },
        supplier: rec.vendor_id.as_str().to_string(),
        document_currency: rec.currency.as_str().to_string(),
        purchase_order_date: Some(rec.order_date),
        total_net_amount: total_net.round_dp(dp),
        plant: rec.plant_id.as_str().to_string(),
        status: rec.status.as_str().to_string(),
        to_purchase_order_item: items,
    }
}

fn bomcad_purchase_order_to_entity(po: &PurchaseOrder) -> PurchaseOrderEntity {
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
    PurchaseOrderEntity {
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
    }
}

fn doc_row_to_purchase_order_entity(doc: &DocumentRow) -> PurchaseOrderEntity {
    let payload: Value = serde_json::from_str(&doc.payload_json).unwrap_or(Value::Null);
    let total = Decimal::from_str(doc.total_str.trim()).unwrap_or(Decimal::ZERO);
    let plant = payload
        .get("plant")
        .or_else(|| payload.get("plant_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    PurchaseOrderEntity {
        purchase_order: doc.doc_id.clone(),
        company_code: doc.company.as_str().to_string(),
        purchase_order_type: "NB".to_string(),
        supplier: doc.party_id.clone().unwrap_or_default(),
        document_currency: doc.currency.clone(),
        purchase_order_date: doc.doc_date.as_deref().and_then(parse_ymd_opt),
        total_net_amount: total,
        plant,
        status: doc.status.clone(),
        to_purchase_order_item: Vec::new(),
    }
}

fn stock_event_to_material_doc(ev: &EventEnvelope) -> Option<MaterialDocumentHeaderEntity> {
    let p = &ev.payload;
    let mblnr = json_str(p, &["mblnr", "material_document", "document_id"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| match ev.seq {
            Some(seq) => format!("MATDOC-{seq:010}"),
            None => format!("MATDOC-{}", &ev.id.to_string()[..8]),
        });

    let sap_code = json_str(p, &["sap_code", "goods_movement_type", "bwart"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| infer_sap_code_from_event_type(&ev.event_type).to_string());

    let posting_date = json_str(p, &["posting_date", "date"])
        .and_then(parse_ymd_opt)
        .unwrap_or_else(|| ev.occurred_at.date_naive());
    let reference = json_str(p, &["reference", "po_id", "order_id"])
        .unwrap_or(&ev.aggregate_id)
        .to_string();
    let order_id = json_str(p, &["order_id"]).unwrap_or("").to_string();
    let default_plant = ev
        .plant
        .as_ref()
        .map(|pl| pl.as_str().to_string())
        .or_else(|| json_str(p, &["plant"]).map(ToOwned::to_owned))
        .unwrap_or_default();
    let default_ccy = json_str(p, &["currency"]).unwrap_or("USD").to_string();
    let default_unit = json_str(p, &["base_unit", "unit"]).unwrap_or("EA").to_string();

    let is_po_ref = sap_code == "101" || sap_code == "102" || reference.starts_with("PO");
    let po_ref = json_str(p, &["po_id", "purchase_order"])
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| if is_po_ref { reference.clone() } else { String::new() });

    let mut items = Vec::new();
    if let Some(deltas) = p.get("layer_deltas").and_then(Value::as_array)
        && !deltas.is_empty()
    {
        for (idx, delta) in deltas.iter().enumerate() {
            let sk = delta.get("stock_key");
            let mat = sk
                .and_then(|k| json_str(k, &["part_id"]))
                .or_else(|| json_str(p, &["part_id"]))
                .unwrap_or(&ev.aggregate_id)
                .to_string();
            let plant = sk
                .and_then(|k| json_str(k, &["plant"]))
                .unwrap_or(&default_plant)
                .to_string();
            let sloc = sk
                .and_then(|k| json_str(k, &["storage_location", "sloc"]))
                .unwrap_or("")
                .to_string();
            let qty_delta = json_decimal(delta, &["qty_delta"]).unwrap_or(Decimal::ZERO);
            let value_delta = json_decimal(delta, &["value_delta"]).unwrap_or(Decimal::ZERO);
            let ccy = json_str(delta, &["currency"])
                .unwrap_or(&default_ccy)
                .to_string();
            let entry_unit = json_str(delta, &["base_unit", "unit"])
                .unwrap_or(&default_unit)
                .to_string();
            let dc = if qty_delta < Decimal::ZERO { "H" } else { "S" };
            items.push(MaterialDocumentItemEntity {
                material_document: mblnr.clone(),
                material_document_item: format!("{:04}", idx + 1),
                goods_movement_type: sap_code.clone(),
                material: mat,
                plant,
                storage_location: sloc,
                quantity_in_entry_unit: qty_delta.abs(),
                entry_unit: normalize_odata_unit(&entry_unit),
                amount_in_company_currency: value_delta.abs(),
                company_code_currency: ccy,
                debit_credit_code: dc.to_string(),
                purchase_order: po_ref.clone(),
                manufacturing_order: order_id.clone(),
            });
        }
    } else if let Some(part_id) = json_str(p, &["part_id"]) {
        let qty = json_decimal(p, &["base_qty", "qty_delta", "qty", "quantity"])
            .unwrap_or(Decimal::ZERO);
        let value = json_decimal(p, &["total_value", "value_delta", "value"])
            .unwrap_or(Decimal::ZERO);
        let sloc = json_str(p, &["storage_location", "sloc"])
            .unwrap_or("")
            .to_string();
        let dc = if qty < Decimal::ZERO { "H" } else { "S" };
        items.push(MaterialDocumentItemEntity {
            material_document: mblnr.clone(),
            material_document_item: "0001".to_string(),
            goods_movement_type: sap_code.clone(),
            material: part_id.to_string(),
            plant: default_plant.clone(),
            storage_location: sloc,
            quantity_in_entry_unit: qty.abs(),
            entry_unit: normalize_odata_unit(&default_unit),
            amount_in_company_currency: value.abs(),
            company_code_currency: default_ccy,
            debit_credit_code: dc.to_string(),
            purchase_order: po_ref,
            manufacturing_order: order_id,
        });
    } else {
        return None;
    }

    let header_plant = items
        .first()
        .map(|i| i.plant.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_plant);

    Some(MaterialDocumentHeaderEntity {
        material_document: mblnr,
        material_document_year: posting_date.format("%Y").to_string(),
        posting_date,
        document_date: posting_date,
        goods_movement_code: sap_gm_code(&sap_code).to_string(),
        reference_document: reference,
        plant: header_plant,
        to_material_document_item: items,
    })
}

fn receipt_doc_to_material_doc(doc: &DocumentRow) -> MaterialDocumentHeaderEntity {
    let payload: Value = serde_json::from_str(&doc.payload_json).unwrap_or(Value::Null);
    let posting_date = doc
        .doc_date
        .as_deref()
        .and_then(parse_ymd_opt)
        .unwrap_or_else(|| Utc::now().date_naive());
    let po_id = json_str(&payload, &["po_id"]).unwrap_or("").to_string();
    let plant = json_str(&payload, &["plant", "plant_id"])
        .unwrap_or("")
        .to_string();
    let total = Decimal::from_str(doc.total_str.trim()).unwrap_or(Decimal::ZERO);
    let item = MaterialDocumentItemEntity {
        material_document: doc.doc_id.clone(),
        material_document_item: "0001".to_string(),
        goods_movement_type: "101".to_string(),
        material: json_str(&payload, &["part_id", "item_id"])
            .unwrap_or("")
            .to_string(),
        plant: plant.clone(),
        storage_location: json_str(&payload, &["storage_location", "sloc"])
            .unwrap_or("RAW")
            .to_string(),
        quantity_in_entry_unit: json_decimal(&payload, &["qty", "quantity"]).unwrap_or(Decimal::ONE),
        entry_unit: "EA".to_string(),
        amount_in_company_currency: total.abs(),
        company_code_currency: doc.currency.clone(),
        debit_credit_code: "S".to_string(),
        purchase_order: po_id.clone(),
        manufacturing_order: String::new(),
    };
    MaterialDocumentHeaderEntity {
        material_document: doc.doc_id.clone(),
        material_document_year: posting_date.format("%Y").to_string(),
        posting_date,
        document_date: posting_date,
        goods_movement_code: "01".to_string(),
        reference_document: po_id,
        plant,
        to_material_document_item: vec![item],
    }
}

fn sap_gm_code(bwart: &str) -> &'static str {
    match bwart.trim() {
        "101" | "102" => "01",
        "261" | "262" | "201" => "03",
        "301" | "311" => "04",
        "601" | "602" => "06",
        _ => "05",
    }
}

fn infer_sap_code_from_event_type(event_type: &str) -> &'static str {
    match event_type {
        "stock.received" => "101",
        "stock.issued" => "261",
        "stock.build_completed" => "101",
        "stock.transferred" => "311",
        "stock.sto_shipped" => "641",
        "stock.sto_received" => "101",
        "stock.scrapped" => "551",
        "stock.cycle_counted" => "701",
        "stock.reversed" => "102",
        _ => "501",
    }
}

fn normalize_odata_unit(raw: &str) -> String {
    Unit::parse(raw)
        .map(|u| u.un_cefact_code().to_string())
        .unwrap_or_else(|_| raw.to_ascii_uppercase())
}

fn parse_ymd_opt(s: &str) -> Option<NaiveDate> {
    let trimmed = s.trim();
    if trimmed.len() >= 10 {
        NaiveDate::parse_from_str(&trimmed[..10], "%Y-%m-%d").ok()
    } else {
        None
    }
}

fn json_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = val.get(*k).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn json_decimal(val: &Value, keys: &[&str]) -> Option<Decimal> {
    for k in keys {
        if let Some(v) = val.get(*k) {
            match v {
                Value::String(s) => {
                    if let Ok(d) = Decimal::from_str(s.trim()) {
                        return Some(d);
                    }
                }
                Value::Number(n) => {
                    if let Ok(d) = Decimal::from_str(&n.to_string()) {
                        return Some(d);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use bomcad_erp_core::{Actor, Currency, Role, VendorId};
    use bomcad_master::{BomLineRecord, PlantMrpSettings};
    use bomcad_procure::PoLine;
    use serde_json::json;
    use tower::ServiceExt;

    async fn get_json(router: &Router, uri: &str) -> (StatusCode, Value) {
        let resp = router
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    async fn post_json(router: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    #[tokio::test]
    async fn live_odata_eliminates_split_brain_for_master_po_migo101_and_sales_orders() {
        let db = Arc::new(TenantDb::open_in_memory().expect("tenant db"));
        let provider = Arc::new(
            TenantDbODataProvider::new(Arc::clone(&db))
                .expect("provider")
                .with_company("US01")
                .with_default_plant("US-01"),
        );
        let router = live_odata_router(provider);

        // 1. Metadata works identically
        let meta_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sap/opu/odata4/bomcad/$metadata")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(meta_resp.status(), StatusCode::OK);
        assert_eq!(
            meta_resp.headers().get("OData-Version").unwrap(),
            "4.0"
        );

        // 2. Write ItemRecord + BomRecord directly to MasterStore AFTER router creation -> immediately live!
        let mut plant_mrp = BTreeMap::new();
        plant_mrp.insert(
            "US-01".to_string(),
            PlantMrpSettings {
                mrp_type: MrpType::PD,
                lead_time_days: 14,
                safety_stock: Decimal::from(25),
                special_procurement: SpecialProcurement::None,
                ..Default::default()
            },
        );
        let item = ItemRecord {
            id: PartId::new("VT-MCR-600"),
            company: CompanyCode::new("US01"),
            sku: "VT-MCR-600".into(),
            name: "VoltTrack 600mm Cable Reel".into(),
            description: "Motorized cable reel".into(),
            kind: ItemKind::Manufactured,
            base_unit: Unit::Ea,
            uom_conversions: vec![],
            standard_unit_cost_6dp: Decimal::new(1450000000, 6),
            default_sell_price: Decimal::from(2495),
            revenue_account: None,
            cogs_account: None,
            inventory_account: None,
            service_tax_category: None,
            cad_part_id: None,
            cad_file: None,
            cad_digest: None,
            min_remaining_shelf_life_days: None,
            total_shelf_life_days: None,
            valuation_method: None,
            plant_mrp,
            revision: None,
            material_status: None,
            purchasing_group: None,
            procurement_type: None,
        };
        let bom = BomRecord {
            id: "BOM-VT-600".into(),
            company: CompanyCode::new("US01"),
            plant_id: PlantId::new("US-01"),
            parent_item_id: PartId::new("VT-MCR-600"),
            revision: bomcad_erp_core::Revision::new("A"),
            alt_bom: "01".into(),
            valid_from: None,
            valid_to: None,
            base_qty: Decimal::ONE,
            lines: vec![BomLineRecord {
                component_item_id: PartId::new("VT-DRUM-600"),
                qty_per: Decimal::ONE,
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
            }],
        };
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &item)?;
            MasterStore::create(tx, &bom)?;
            Ok(())
        })
        .expect("seed master");

        let (st, prod_json) = get_json(
            &router,
            "/sap/opu/odata4/bomcad/API_PRODUCT_SRV/A_Product?$filter=Product%20eq%20'VT-MCR-600'&$expand=to_Plant&$count=true",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(prod_json["@odata.count"], 1);
        assert_eq!(prod_json["value"][0]["Product"], "VT-MCR-600");
        assert_eq!(prod_json["value"][0]["to_Plant"][0]["Plant"], "US-01");
        assert_eq!(
            prod_json["value"][0]["to_Plant"][0]["PlannedDeliveryDurationInDays"],
            14
        );

        let (st, bom_json) = get_json(
            &router,
            "/sap/opu/odata4/bomcad/API_BILL_OF_MATERIAL_SRV/MaterialBOM('BOM-VT-600')?$expand=to_BillOfMaterialItem",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(bom_json["Material"], "VT-MCR-600");
        assert_eq!(
            bom_json["to_BillOfMaterialItem"][0]["BillOfMaterialComponent"],
            "VT-DRUM-600"
        );

        // 3. Draft a real PurchaseOrder into TenantDb (same path as POST /api/procure/orders) -> live in OData!
        let buyer = Actor {
            id: "marcus".into(),
            display_name: "Marcus".into(),
            roles: vec![Role::Buyer],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };
        let po = PurchaseOrder::draft(
            "PO-LIVE-9001",
            CompanyCode::new("US01"),
            PlantId::new("US-01"),
            VendorId::new("VEND-SEW"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 10,
                part_id: PartId::new("VT-DRUM-600"),
                description: "600mm Steel Drum".into(),
                ordered_qty: Decimal::from(10),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: Decimal::new(54000, 2),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: NaiveDate::from_ymd_opt(2026, 7, 1),
            }],
            &buyer,
            db.as_ref(),
            "procure-api",
        )
        .expect("draft po");
        assert_eq!(po.id, "PO-LIVE-9001");

        let (st, po_json) = get_json(
            &router,
            "/sap/opu/odata4/bomcad/API_PURCHASEORDER_PROCESS_SRV/PurchaseOrder?$filter=Supplier%20eq%20'VEND-SEW'&$expand=to_PurchaseOrderItem",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(po_json["value"].as_array().unwrap().len(), 1);
        assert_eq!(po_json["value"][0]["PurchaseOrder"], "PO-LIVE-9001");
        assert_eq!(po_json["value"][0]["TotalNetAmount"], "5400.00");
        assert_eq!(
            po_json["value"][0]["to_PurchaseOrderItem"][0]["Material"],
            "VT-DRUM-600"
        );

        // 4. Append a real MIGO 101 stock.received event -> immediately live in A_MaterialDocumentHeader!
        let migo_ev = EventEnvelope::new(
            "US01",
            Some(PlantId::new("US-01")),
            "wh-clerk",
            "ledger",
            "stock",
            "VT-DRUM-600",
            "stock.received",
            json!({
                "sap_code": "101",
                "part_id": "VT-DRUM-600",
                "posting_date": "2026-06-15",
                "reference": "PO-LIVE-9001",
                "base_unit": "ea",
                "base_qty": "10",
                "currency": "USD",
                "total_value": "5400.00",
                "layer_deltas": [{
                    "stock_key": {
                        "company": "US01",
                        "plant": "US-01",
                        "storage_location": "RAW",
                        "part_id": "VT-DRUM-600",
                        "bucket": "unrestricted"
                    },
                    "qty_delta": "10",
                    "value_delta": "5400.00",
                    "currency": "USD",
                    "base_unit": "ea"
                }]
            }),
        );
        db.append(&[migo_ev]).expect("append migo 101");

        let (st, mdoc_json) = get_json(
            &router,
            "/sap/opu/odata4/bomcad/API_MATERIAL_DOCUMENT_SRV/A_MaterialDocumentHeader?$expand=to_MaterialDocumentItem",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(mdoc_json["value"].as_array().unwrap().len(), 1);
        assert_eq!(mdoc_json["value"][0]["GoodsMovementCode"], "01");
        assert_eq!(mdoc_json["value"][0]["ReferenceDocument"], "PO-LIVE-9001");
        assert_eq!(
            mdoc_json["value"][0]["to_MaterialDocumentItem"][0]["GoodsMovementType"],
            "101"
        );
        assert_eq!(
            mdoc_json["value"][0]["to_MaterialDocumentItem"][0]["QuantityInEntryUnit"],
            "10"
        );

        // 5. POST A_SalesOrder via OData v4 -> IMMEDIATELY visible in EventStore replay, proj_documents,
        //    MasterStore, AND subsequent GET A_SalesOrder!
        let create_body = json!({
            "SalesOrder": "SO-ODATA-777",
            "SalesOrganization": "US01",
            "SoldToParty": "CUST-CRANE-01",
            "PurchaseOrderByCustomer": "CPO-CRANE-99",
            "TransactionCurrency": "USD",
            "SalesOrderDate": "2026-06-16",
            "RequestedDeliveryDate": "2026-07-10",
            "Plant": "US-01",
            "to_Item": [{
                "Material": "VT-MCR-600",
                "SalesOrderItemText": "VoltTrack 600mm Reel",
                "RequestedQuantity": "2",
                "RequestedQuantityUnit": "EA",
                "UnitPrice": "2495.00"
            }]
        });
        let (st, created_json) = post_json(
            &router,
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
            create_body.clone(),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(created_json["SalesOrder"], "SO-ODATA-777");
        assert_eq!(created_json["TotalNetAmount"], "4990.00");

        // Duplicate explicit ID must fail with 400
        let (dup_st, _) = post_json(
            &router,
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder",
            create_body,
        )
        .await;
        assert_eq!(dup_st, StatusCode::BAD_REQUEST);

        // Visible in canonical SalesOrder::replay_from_store (used by /api/sales/orders & MD04)
        let replayed = SalesOrder::replay_from_store(db.as_ref(), "SO-ODATA-777")
            .expect("replayed from TenantDb EventStore");
        assert_eq!(replayed.customer_po.as_deref(), Some("CPO-CRANE-99"));
        assert_eq!(replayed.subtotal, Decimal::new(499000, 2));
        assert_eq!(replayed.lines.len(), 1);

        // Visible in CQRS proj_documents
        let docs = db
            .query_documents(&CompanyCode::new("US01"), Some("so"), None)
            .expect("proj_documents");
        assert!(docs.iter().any(|d| d.doc_id == "SO-ODATA-777"));

        // Visible in MasterStore::get::<SalesOrderRecord>
        let stored_master = db
            .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, "SO-ODATA-777"))
            .expect("master query")
            .expect("SalesOrderRecord present");
        assert_eq!(
            stored_master.data.customer_po.as_deref(),
            Some("CPO-CRANE-99")
        );

        // Visible in GET A_SalesOrder with $orderby / $expand
        let (st, so_list) = get_json(
            &router,
            "/sap/opu/odata4/bomcad/API_SALES_ORDER_SRV/A_SalesOrder?$expand=to_Item&$orderby=SalesOrder%20asc",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(so_list["value"].as_array().unwrap().len(), 1);
        assert_eq!(so_list["value"][0]["SalesOrder"], "SO-ODATA-777");
        assert_eq!(so_list["value"][0]["to_Item"][0]["Material"], "VT-MCR-600");
    }
}
