//! RBAC authentication, authorization, and company/plant scope isolation middleware for the
//! mounted SAP S/4HANA OData v4 router (`/sap/opu/odata4/bomcad/...`).

use std::collections::BTreeSet;

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bomcad_erp_core::{Actor, CompanyCode, EventEnvelope, Permission, PlantId};
use bomcad_wire::{ODATA_VERSION_HEADER, ODATA_VERSION_VALUE, ODataQuery, SalesOrderEntity};
use serde_json::{Map, Value, json};

use crate::rbac::{
    authorize, authorize_any_company, extract_actor_for_state, is_agent_or_auditor_only,
};
use crate::state::AppState;

const MAX_ODATA_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ODataServiceKind {
    Metadata,
    Product,
    MaterialBom,
    SalesOrder,
    PurchaseOrder,
    MaterialDocument,
    Unknown,
}

fn classify_odata_service(path: &str) -> ODataServiceKind {
    if path.ends_with("/$metadata") {
        ODataServiceKind::Metadata
    } else if path.contains("/API_PRODUCT_SRV/") {
        ODataServiceKind::Product
    } else if path.contains("/API_BILL_OF_MATERIAL_SRV/") {
        ODataServiceKind::MaterialBom
    } else if path.contains("/API_SALES_ORDER_SRV/") {
        ODataServiceKind::SalesOrder
    } else if path.contains("/API_PURCHASEORDER_PROCESS_SRV/") {
        ODataServiceKind::PurchaseOrder
    } else if path.contains("/API_MATERIAL_DOCUMENT_SRV/") {
        ODataServiceKind::MaterialDocument
    } else {
        ODataServiceKind::Unknown
    }
}

fn odata_error_response(status: StatusCode, message: impl Into<String>) -> Response {
    let msg = message.into();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(
        ODATA_VERSION_HEADER,
        HeaderValue::from_static(ODATA_VERSION_VALUE),
    );
    let body = json!({
        "ok": false,
        "error": {
            "code": status.as_u16().to_string(),
            "message": msg,
        }
    });
    (status, headers, axum::Json(body)).into_response()
}

fn plant_authorized(plant_str: &str, state: &AppState, actor: &Actor) -> bool {
    let trimmed = plant_str.trim();
    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    if trimmed.is_empty() {
        return !is_scoped;
    }
    let plant = PlantId::new(trimmed);
    match state.company_for_plant(&plant) {
        Some(company) => actor.can_access_scope(&company, Some(&plant)),
        None => !is_scoped,
    }
}

fn entity_authorized_and_scoped(
    entity: &mut Map<String, Value>,
    service: ODataServiceKind,
    state: &AppState,
    actor: &Actor,
) -> bool {
    match service {
        ODataServiceKind::SalesOrder => {
            let sales_org = entity
                .get("SalesOrganization")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if sales_org.is_empty() {
                return false;
            }
            let co = CompanyCode::new(sales_org);
            let plant = entity
                .get("Plant")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PlantId::new);
            if plant.is_none() && !actor.allowed_plants.is_empty() {
                return false;
            }
            if !actor.can_access_scope(&co, plant.as_ref()) {
                return false;
            }
            if let Some(ref pl) = plant
                && !plant_authorized(pl.as_str(), state, actor)
            {
                return false;
            }
            if let Some(Value::Array(items)) = entity.get_mut("to_Item") {
                items.retain(|item| {
                    match item
                        .get("ProductionPlant")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(ps) => plant_authorized(ps, state, actor),
                        None => {
                            actor.allowed_plants.is_empty() && actor.can_access_scope(&co, None)
                        }
                    }
                });
            }
            true
        }
        ODataServiceKind::PurchaseOrder => {
            let co_str = entity
                .get("CompanyCode")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if co_str.is_empty() {
                return false;
            }
            let co = CompanyCode::new(co_str);
            let plant = entity
                .get("Plant")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PlantId::new);
            if plant.is_none() && !actor.allowed_plants.is_empty() {
                return false;
            }
            if !actor.can_access_scope(&co, plant.as_ref()) {
                return false;
            }
            if let Some(ref pl) = plant
                && !plant_authorized(pl.as_str(), state, actor)
            {
                return false;
            }
            if let Some(Value::Array(items)) = entity.get_mut("to_PurchaseOrderItem") {
                items.retain(|item| {
                    match item
                        .get("Plant")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(ps) => plant_authorized(ps, state, actor),
                        None => {
                            actor.allowed_plants.is_empty() && actor.can_access_scope(&co, None)
                        }
                    }
                });
            }
            true
        }
        ODataServiceKind::Product => {
            let existing_plant = entity
                .get("Plant")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let mut selected_plant_obj: Option<Map<String, Value>> = None;
            let mut had_to_plant_entries = false;
            if let Some(Value::Array(plants)) = entity.get_mut("to_Plant")
                && !plants.is_empty()
            {
                had_to_plant_entries = true;
                plants.retain(|p| {
                    p.get("Plant")
                        .and_then(Value::as_str)
                        .is_some_and(|ps| plant_authorized(ps, state, actor))
                });
                if plants.is_empty() {
                    return false;
                }
                let chosen = existing_plant
                    .as_deref()
                    .and_then(|ep| {
                        plants.iter().find(|p| {
                            p.get("Plant")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                == Some(ep)
                        })
                    })
                    .or_else(|| plants.first());
                if let Some(Value::Object(m)) = chosen {
                    selected_plant_obj = Some(m.clone());
                }
            }
            if had_to_plant_entries {
                if let Some(plant_map) = selected_plant_obj {
                    for field in [
                        "Plant",
                        "MRPType",
                        "PlannedDeliveryDurationInDays",
                        "SafetyStockQuantity",
                        "IsPhantom",
                    ] {
                        if let Some(val) = plant_map.get(field) {
                            entity.insert(field.to_string(), val.clone());
                        }
                    }
                }
                return true;
            }
            let plant_str = existing_plant.as_deref().unwrap_or("");
            plant_authorized(plant_str, state, actor)
        }
        ODataServiceKind::MaterialBom => {
            let plant_str = entity
                .get("Plant")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            plant_authorized(plant_str, state, actor)
        }
        ODataServiceKind::MaterialDocument => {
            let plant_str = entity
                .get("Plant")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !plant_authorized(plant_str, state, actor) {
                return false;
            }
            if let Some(Value::Array(items)) = entity.get_mut("to_MaterialDocumentItem") {
                items.retain(|item| {
                    match item
                        .get("Plant")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(ps) => plant_authorized(ps, state, actor),
                        None => actor.allowed_plants.is_empty(),
                    }
                });
            }
            true
        }
        ODataServiceKind::Metadata => true,
        ODataServiceKind::Unknown => false,
    }
}

struct ParsedClientQuery {
    inner_query: String,
    odata_query: ODataQuery,
}

fn schema_fields_for_service(service: ODataServiceKind) -> Option<&'static [&'static str]> {
    match service {
        ODataServiceKind::Product => Some(&[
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
        ODataServiceKind::MaterialBom => Some(&[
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
        ODataServiceKind::SalesOrder => Some(&[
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
        ODataServiceKind::PurchaseOrder => Some(&[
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
        ODataServiceKind::MaterialDocument => Some(&[
            "MaterialDocument",
            "MaterialDocumentYear",
            "PostingDate",
            "DocumentDate",
            "GoodsMovementCode",
            "ReferenceDocument",
            "Plant",
            "to_MaterialDocumentItem",
        ]),
        ODataServiceKind::Metadata | ODataServiceKind::Unknown => None,
    }
}

fn split_client_query(
    raw_query: &str,
    service: ODataServiceKind,
) -> Result<ParsedClientQuery, String> {
    let mut inner_params: Vec<String> = Vec::new();
    let mut normalized_parts: Vec<String> = Vec::new();
    let mut seen_system_options: BTreeSet<String> = BTreeSet::new();

    for pair in raw_query.split('&').filter(|s| !s.is_empty()) {
        let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
        let decoded_k = percent_decode_strict(raw_k)?;
        let _decoded_v = percent_decode_strict(raw_v)?;
        let key_lower = decoded_k.trim().to_ascii_lowercase();
        if key_lower.starts_with('$') && !seen_system_options.insert(key_lower.clone()) {
            return Err(format!(
                "duplicate OData system query option '{}'",
                decoded_k.trim()
            ));
        }
        match key_lower.as_str() {
            "$select" | "$top" | "$skip" | "$count" | "$expand" | "$filter" | "$orderby" => {
                normalized_parts.push(format!("{key_lower}={raw_v}"));
            }
            other if other.starts_with('$') => {
                return Err(format!(
                    "unsupported OData system query option '{}'",
                    decoded_k.trim()
                ));
            }
            _ => {
                inner_params.push(pair.to_string());
                normalized_parts.push(pair.to_string());
            }
        }
    }

    let odata_query = ODataQuery::parse(&normalized_parts.join("&")).map_err(|e| e.to_string())?;
    if let Some(allowed) = schema_fields_for_service(service) {
        odata_query
            .validate_schema_fields(allowed)
            .map_err(|e| e.to_string())?;
    }
    let nav_props = nav_props_for_service(service);
    if !matches!(service, ODataServiceKind::Metadata | ODataServiceKind::Unknown) {
        odata_query
            .validate_expand_fields(nav_props)
            .map_err(|e| e.to_string())?;
    }

    // Fetch full entities + navigation properties from the inner OData router with `$filter`,
    // `$orderby`, `$top`, `$skip`, `$count`, and `$select` stripped so RBAC filtering and
    // multi-plant field re-projection ALWAYS run BEFORE client query evaluation.
    if !nav_props.is_empty() {
        inner_params.push("$expand=*".to_string());
    }

    Ok(ParsedClientQuery {
        inner_query: inner_params.join("&"),
        odata_query,
    })
}

fn percent_decode_strict(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(format!(
                    "malformed percent-encoding in OData query parameter '{input}'"
                ));
            }
            let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) else {
                return Err(format!(
                    "malformed percent-encoding in OData query parameter '{input}'"
                ));
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| format!("invalid UTF-8 in percent-decoded OData query parameter '{input}'"))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn apply_single_entity_projection(
    entity: &mut Map<String, Value>,
    q: &ODataQuery,
    nav_props: &[&str],
) {
    let expand_all = q.expand.iter().any(|e| e == "*");
    for nav in nav_props {
        let keep_nav = expand_all || q.expand.iter().any(|e| e == nav);
        if !keep_nav {
            entity.remove(*nav);
        }
    }
    if !q.select.is_empty() {
        let mut projected = Map::new();
        for key in &q.select {
            if let Some(v) = entity.remove(key) {
                projected.insert(key.clone(), v);
            }
        }
        for nav in nav_props {
            if (expand_all || q.expand.iter().any(|e| e == nav))
                && let Some(v) = entity.remove(*nav)
            {
                projected.insert((*nav).to_string(), v);
            }
        }
        // Preserve `@odata.context` for single-entity responses.
        if let Some(ctx) = entity.remove("@odata.context") {
            projected.insert("@odata.context".into(), ctx);
        }
        *entity = projected;
    }
}

fn nav_props_for_service(service: ODataServiceKind) -> &'static [&'static str] {
    match service {
        ODataServiceKind::Product => &["to_Plant"],
        ODataServiceKind::MaterialBom => &["to_BillOfMaterialItem"],
        ODataServiceKind::SalesOrder => &["to_Item"],
        ODataServiceKind::PurchaseOrder => &["to_PurchaseOrderItem"],
        ODataServiceKind::MaterialDocument => &["to_MaterialDocumentItem"],
        ODataServiceKind::Metadata | ODataServiceKind::Unknown => &[],
    }
}

fn strip_head_body(resp: Response, is_head: bool) -> Response {
    if !is_head {
        return resp;
    }
    let (parts, _body) = resp.into_parts();
    Response::from_parts(parts, Body::empty())
}

/// Axum middleware enforcing BOMCAD RBAC and company/plant scope isolation across all mounted
/// SAP S/4HANA OData v4 routes.
pub async fn odata_rbac_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let is_head = method == Method::HEAD;
    let actor = match extract_actor_for_state(req.headers(), &state) {
        Ok(a) => a,
        Err((status, msg)) => return strip_head_body(odata_error_response(status, msg), is_head),
    };

    let store = state.store();
    let known_companies = state.inner.snapshot.known_companies(&*store);
    let default_co = state.inner.snapshot.default_company(&*store);
    let path = req.uri().path().to_string();
    let service = classify_odata_service(&path);

    // 1. Mutating OData requests (POST A_SalesOrder, etc.)
    if method != Method::GET && method != Method::HEAD {
        if is_agent_or_auditor_only(&actor) {
            return odata_error_response(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: actor '{}' with Agent/Auditor role cannot directly create or mutate SAP OData entities",
                    actor.id
                ),
            );
        }

        let (parts, body) = req.into_parts();
        let bytes = match to_bytes(body, MAX_ODATA_BODY_BYTES).await {
            Ok(b) => b,
            Err(e) => {
                return odata_error_response(
                    StatusCode::BAD_REQUEST,
                    format!("failed reading OData request body: {e}"),
                );
            }
        };

        let parsed_body: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                // Still enforce base write permission before returning parse error.
                if let Err((st, msg)) =
                    authorize_any_company(&actor, Permission::ConfigureQuote, &known_companies, &default_co)
                {
                    return odata_error_response(st, msg);
                }
                let rebuilt = Request::from_parts(parts, Body::from(bytes));
                return next.run(rebuilt).await;
            }
        };

        let sales_org = parsed_body
            .get("SalesOrganization")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(CompanyCode::new)
            .unwrap_or_else(|| default_co.clone());

        let header_plant = parsed_body
            .get("Plant")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PlantId::new);

        if header_plant.is_none() && !actor.allowed_plants.is_empty() {
            return odata_error_response(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: plant-scoped actor '{}' must specify an authorized Plant",
                    actor.id
                ),
            );
        }

        if let Err((st, msg)) = authorize(
            &actor,
            Permission::ConfigureQuote,
            &sales_org,
            header_plant.as_ref(),
        ) {
            return odata_error_response(st, msg);
        }

        // Cross-check header Plant against authoritative company ownership to prevent spoofing.
        if let Some(ref plant) = header_plant
            && let Some(owner_co) = state.company_for_plant(plant)
        {
            if let Err((st, msg)) =
                authorize(&actor, Permission::ConfigureQuote, &owner_co, Some(plant))
            {
                return odata_error_response(st, msg);
            }
            if owner_co != sales_org {
                return odata_error_response(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Plant '{}' belongs to company '{}', which disagrees with SalesOrganization '{}'",
                        plant, owner_co, sales_org
                    ),
                );
            }
        }

        // Authorize every line item's ProductionPlant and cross-check company ownership
        // against SalesOrganization so POST never accepts an order whose replay policy drops it.
        if let Some(items) = parsed_body.get("to_Item").and_then(Value::as_array) {
            for item in items {
                if let Some(p_str) = item
                    .get("ProductionPlant")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let item_plant = PlantId::new(p_str);
                    let owner_co_opt = state.company_for_plant(&item_plant);
                    let item_co = owner_co_opt
                        .clone()
                        .unwrap_or_else(|| sales_org.clone());
                    if let Err((st, msg)) =
                        authorize(&actor, Permission::ConfigureQuote, &item_co, Some(&item_plant))
                    {
                        return odata_error_response(st, msg);
                    }
                    if let Some(owner_co) = owner_co_opt {
                        if owner_co != sales_org {
                            return odata_error_response(
                                StatusCode::BAD_REQUEST,
                                format!(
                                    "Item ProductionPlant '{}' belongs to company '{}', which disagrees with SalesOrganization '{}'",
                                    item_plant, owner_co, sales_org
                                ),
                            );
                        }
                    }
                    if state.inner.snapshot.company_for_plant(&item_plant).is_none()
                        && let Some(ref hp) = header_plant
                        && &item_plant != hp
                    {
                        return odata_error_response(
                            StatusCode::BAD_REQUEST,
                            format!(
                                "Item ProductionPlant '{}' has unknown company ownership and disagrees with header Plant '{}'",
                                item_plant, hp
                            ),
                        );
                    }
                }
            }
        }

        let rebuilt = Request::from_parts(parts, Body::from(bytes));
        let resp = next.run(rebuilt).await;
        if service == ODataServiceKind::SalesOrder && resp.status() == StatusCode::CREATED {
            let (resp_parts, resp_body) = resp.into_parts();
            let resp_bytes = match to_bytes(resp_body, MAX_ODATA_BODY_BYTES).await {
                Ok(b) => b,
                Err(e) => {
                    return odata_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("failed reading created OData sales order response: {e}"),
                    );
                }
            };
            if let Ok(mut entity_val) = serde_json::from_slice::<Value>(&resp_bytes) {
                if let Some(obj) = entity_val.as_object_mut() {
                    obj.remove("@odata.context");
                }
                if let Ok(created_so) =
                    serde_json::from_value::<SalesOrderEntity>(entity_val.clone())
                {
                    let ev_co = if created_so.sales_organization.trim().is_empty() {
                        sales_org.clone()
                    } else {
                        CompanyCode::new(created_so.sales_organization.trim())
                    };
                    let ev_plant = if created_so.plant.trim().is_empty() {
                        header_plant.clone()
                    } else {
                        Some(PlantId::new(created_so.plant.trim()))
                    };
                    let env = EventEnvelope::new(
                        ev_co,
                        ev_plant,
                        &actor.id,
                        "bomcad-server-odata",
                        "sales_order",
                        &created_so.sales_order,
                        "sales_order.odata_created",
                        entity_val,
                    );
                    if let Err(e) = state.append_and_broadcast(&[env]) {
                        return odata_error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("failed persisting OData sales order event: {e}"),
                        );
                    }
                }
            }
            return Response::from_parts(resp_parts, Body::from(resp_bytes));
        }
        return resp;
    }

    // 2. Read OData requests (GET / HEAD)
    if let Err((st, msg)) =
        authorize_any_company(&actor, Permission::ReadAll, &known_companies, &default_co)
    {
        return strip_head_body(odata_error_response(st, msg), is_head);
    }

    let is_scoped = !actor.allowed_companies.is_empty() || !actor.allowed_plants.is_empty();
    if !is_scoped || service == ODataServiceKind::Metadata {
        return next.run(req).await;
    }

    // Scoped actor on entity GET/HEAD: rewrite HEAD -> GET and strip client query options so full
    // scope keys are returned, run full RBAC filtering + scoping, recompute Content-Length, and
    // strip the body afterward for HEAD requests.
    let (mut parts, body) = req.into_parts();
    if is_head {
        parts.method = Method::GET;
    }
    let orig_query = parts.uri.query().unwrap_or("");
    let client_q = match split_client_query(orig_query, service) {
        Ok(q) => q,
        Err(msg) => return strip_head_body(odata_error_response(StatusCode::BAD_REQUEST, msg), is_head),
    };

    let new_path_and_query = if client_q.inner_query.is_empty() {
        path.clone()
    } else {
        format!("{path}?{}", client_q.inner_query)
    };
    match new_path_and_query.parse::<Uri>() {
        Ok(new_uri) => parts.uri = new_uri,
        Err(e) => {
            return strip_head_body(
                odata_error_response(
                    StatusCode::BAD_REQUEST,
                    format!("invalid OData request URI: {e}"),
                ),
                is_head,
            );
        }
    }

    let inner_req = Request::from_parts(parts, body);
    let resp = next.run(inner_req).await;
    if resp.status() != StatusCode::OK {
        return strip_head_body(resp, is_head);
    }

    let (resp_parts, resp_body) = resp.into_parts();
    let resp_bytes = match to_bytes(resp_body, MAX_ODATA_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return strip_head_body(
                odata_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed reading OData response: {e}"),
                ),
                is_head,
            );
        }
    };

    // Fail closed if a 200 OK OData payload cannot be parsed as JSON or is not a JSON object.
    let mut payload = match serde_json::from_slice::<Value>(&resp_bytes) {
        Ok(v) => v,
        Err(e) => {
            return strip_head_body(
                odata_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed parsing OData JSON payload for RBAC enforcement: {e}"),
                ),
                is_head,
            );
        }
    };

    let nav_props = nav_props_for_service(service);

    let Some(obj) = payload.as_object_mut() else {
        return strip_head_body(
            odata_error_response(
                StatusCode::FORBIDDEN,
                format!(
                    "unauthorized: actor '{}' cannot access unverified non-object OData payload",
                    actor.id
                ),
            ),
            is_head,
        );
    };

    if let Some(Value::Array(values)) = obj.get_mut("value") {
        let mut filtered = Vec::with_capacity(values.len());
        for mut item in std::mem::take(values) {
            if let Some(m) = item.as_object_mut()
                && entity_authorized_and_scoped(m, service, &state, &actor)
            {
                filtered.push(item);
            }
        }
        let (total_count, projected) = match client_q.odata_query.apply(&filtered, nav_props) {
            Ok(res) => res,
            Err(e) => {
                return strip_head_body(
                    odata_error_response(StatusCode::BAD_REQUEST, e.to_string()),
                    is_head,
                );
            }
        };
        *values = projected;
        if client_q.odata_query.count {
            obj.insert("@odata.count".into(), json!(total_count));
        } else {
            obj.remove("@odata.count");
        }
    } else {
        // Single-entity lookup (`Entity('key')`): deny cross-scope access with 403 Forbidden.
        if !entity_authorized_and_scoped(obj, service, &state, &actor) {
            return strip_head_body(
                odata_error_response(
                    StatusCode::FORBIDDEN,
                    format!(
                        "unauthorized: actor '{}' lacks company/plant scope for this OData entity",
                        actor.id
                    ),
                ),
                is_head,
            );
        }
        apply_single_entity_projection(obj, &client_q.odata_query, nav_props);
    }

    let out_bytes = match serde_json::to_vec(&payload) {
        Ok(b) => b,
        Err(e) => {
            return strip_head_body(
                odata_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed serializing filtered OData response: {e}"),
                ),
                is_head,
            );
        }
    };
    let mut headers = resp_parts.headers;
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(out_bytes.len()));
    if is_head {
        (StatusCode::OK, headers, Body::empty()).into_response()
    } else {
        (StatusCode::OK, headers, out_bytes).into_response()
    }
}
