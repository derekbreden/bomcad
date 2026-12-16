//! Conversion of Books estimates into catalog-backed Sales Orders with automatic
//! service-item provisioning and mirrored QuoteEstimateRecord persistence.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    AccountCode, Authorizer, Currency, CustomerId, ErpError, EventEnvelope, EventStore, PartId,
    Permission, PlantId, Role, Unit,
};
use bomcad_ledger::inventory_service::{
    FlexDec, company_currency, enforce_write_any, list_all_master, parse_date_opt,
    resolve_company_code,
};
use bomcad_master::{
    CustomerRecord, ItemKind, ItemRecord, MasterStore, PlantRecord, QuoteEstimateRecord,
    QuoteLineRecord, QuoteMode, QuoteStatus, SalesOrderLineRecord, SalesOrderRecord,
    SalesOrderStatus as MasterSalesOrderStatus,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

use crate::{SalesOrder, SalesOrderLine};

use super::quotes::{build_quote_converted_lifecycle_event, ensure_quote_awardable};
use super::{
    PERMS_WRITE_OR_CANCEL_SALES, SalesOrdersCaller, SalesOrdersError, SalesOrdersOutcome,
    SalesOrdersResult,
};

#[derive(Debug, Deserialize)]
pub struct ConvertEstimateLineInput {
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub qty: FlexDec,
    pub unit_price: FlexDec,
}

#[derive(Debug, Deserialize)]
pub struct ConvertEstimateToSalesOrderRequest {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub customer_name: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub requested_ship_date: Option<String>,
    #[serde(default)]
    pub customer_po: Option<String>,
    #[serde(default)]
    pub lines: Vec<ConvertEstimateLineInput>,
}

/// Converts a Books Estimate into a catalog-backed `SalesOrderRecord`, auto-provisioning
/// a valid `ItemKind::Service` catalog item (`SVC-EST-GENERAL` or an existing company service
/// item) when lines reference `"SERVICE"`, an empty SKU, or an uncataloged SKU.
pub fn convert_estimate_to_sales_order(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    estimate_id: &str,
    req: ConvertEstimateToSalesOrderRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    if caller.is_agent
        || caller.actor.roles.is_empty()
        || caller.actor.roles.iter().all(|r| *r == Role::Agent)
    {
        return Err(SalesOrdersError::Forbidden(
            "automated agents cannot convert estimates to sales orders directly; human authorization is required".into(),
        ));
    }

    let est_id = estimate_id.trim().to_string();
    if est_id.is_empty() {
        return Err(SalesOrdersError::Validation(
            "estimate_id cannot be empty".into(),
        ));
    }

    let lc = caller.as_ledger_caller();
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => {
            let mut plants = list_all_master::<PlantRecord>(db, &company)?;
            plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
            plants
                .into_iter()
                .next()
                .map(|p| p.plant_id)
                .unwrap_or_else(|| PlantId::new("P100"))
        }
    };

    enforce_write_any(lc, &company, Some(&plant), PERMS_WRITE_OR_CANCEL_SALES)?;
    Authorizer::check(caller.actor, Permission::WriteDraft, &company, Some(&plant))?;

    let currency = match req
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(code) => Currency::new(code)?,
        None => company_currency(db, &company)?,
    };

    let today = bomcad_erp_core::calendar::business_date(Utc::now(), req.utc_offset_minutes);
    let requested_date = parse_date_opt(req.requested_ship_date.as_deref(), "requested_ship_date")?
        .unwrap_or(today + chrono::Duration::days(14));

    let existing_quote = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, &est_id))?
        .filter(|s| s.data.company == company && !s.status.eq_ignore_ascii_case("archived"));
    let prior_lifecycle_status = ensure_quote_awardable(
        db,
        &company,
        &est_id,
        existing_quote.as_ref().map(|s| &s.data),
        today,
    )?;

    let raw_customer_hint = req
        .customer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing_quote
                .as_ref()
                .map(|q| q.data.customer_id.as_str().to_string())
                .filter(|s| !s.trim().is_empty())
        });
    let customer_name_hint = req
        .customer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut resolved_customer: Option<CustomerRecord> = if let Some(ref cid) = raw_customer_hint {
        db.with_reader(|conn| {
            if let Some(s) = MasterStore::get::<CustomerRecord>(conn, cid)?
                && s.data.company == company
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            if let Some(s) = MasterStore::get_by_code::<CustomerRecord>(conn, company.as_str(), cid)?
                && !s.status.eq_ignore_ascii_case("archived")
            {
                return Ok(Some(s.data));
            }
            Ok(None)
        })?
    } else {
        None
    };

    if resolved_customer.is_none()
        && let Some(cname) = customer_name_hint
    {
        let all_customers = list_all_master::<CustomerRecord>(db, &company)?;
        resolved_customer = all_customers
            .into_iter()
            .find(|c| c.name.trim().eq_ignore_ascii_case(cname));
    }

    let canonical_customer_id = resolved_customer
        .as_ref()
        .map(|c| c.id.clone())
        .or_else(|| raw_customer_hint.map(CustomerId::new))
        .unwrap_or_else(|| CustomerId::new("CUST-001"));

    let existing_items = list_all_master::<ItemRecord>(db, &company)?;
    let mut items_by_id: BTreeMap<String, PartId> = BTreeMap::new();
    let mut items_by_sku: BTreeMap<String, PartId> = BTreeMap::new();
    let mut existing_service_item: Option<PartId> = None;
    for item in &existing_items {
        items_by_id.insert(item.id.as_str().to_ascii_uppercase(), item.id.clone());
        if !item.sku.trim().is_empty() {
            items_by_sku.insert(item.sku.trim().to_ascii_uppercase(), item.id.clone());
        }
        if item.id.as_str().eq_ignore_ascii_case("SVC-EST-GENERAL") {
            existing_service_item = Some(item.id.clone());
        } else if existing_service_item.is_none() && item.kind == ItemKind::Service {
            existing_service_item = Some(item.id.clone());
        }
    }

    let mut ensured_service_item_id: Option<PartId> = None;
    let mut ensure_catalog_service_item = || -> SalesOrdersResult<PartId> {
        if let Some(ref cached) = ensured_service_item_id {
            return Ok(cached.clone());
        }
        if let Some(ref existing) = existing_service_item {
            ensured_service_item_id = Some(existing.clone());
            return Ok(existing.clone());
        }
        let created_id = db.with_writer_tx(|tx| {
            let candidate_id = match MasterStore::get::<ItemRecord>(tx, "SVC-EST-GENERAL")? {
                None => "SVC-EST-GENERAL".to_string(),
                Some(stored)
                    if stored.data.company == company
                        && !stored.status.eq_ignore_ascii_case("archived") =>
                {
                    return Ok(stored.data.id);
                }
                Some(_) => format!("SVC-EST-{}", company.as_str()),
            };
            if let Some(stored) = MasterStore::get::<ItemRecord>(tx, &candidate_id)?
                && stored.data.company == company
                && !stored.status.eq_ignore_ascii_case("archived")
            {
                return Ok(stored.data.id);
            }
            let svc_part = PartId::new(&candidate_id);
            let svc_item = ItemRecord {
                id: svc_part.clone(),
                company: company.clone(),
                sku: candidate_id.clone(),
                name: "General Estimate Service".to_string(),
                description: "Catalog service item auto-ensured for converted Books estimates"
                    .to_string(),
                kind: ItemKind::Service,
                base_unit: Unit::Ea,
                uom_conversions: Vec::new(),
                standard_unit_cost_6dp: Decimal::ZERO,
                default_sell_price: Decimal::ZERO,
                revenue_account: Some(AccountCode::from("4050")),
                cogs_account: None,
                inventory_account: None,
                service_tax_category: None,
                cad_part_id: None,
                cad_file: None,
                cad_digest: None,
                min_remaining_shelf_life_days: None,
                total_shelf_life_days: None,
                valuation_method: None,
                plant_mrp: BTreeMap::new(),
                revision: None,
                material_status: None,
                purchasing_group: None,
                procurement_type: None,
            };
            MasterStore::create(tx, &svc_item)?;
            Ok(svc_part)
        })?;
        ensured_service_item_id = Some(created_id.clone());
        Ok(created_id)
    };

    struct NormalizedEstLine {
        raw_item_id: String,
        description: String,
        qty: Decimal,
        unit: Unit,
        unit_price: Decimal,
    }
    let normalized_inputs: Vec<NormalizedEstLine> = if !req.lines.is_empty() {
        let mut out = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.iter().enumerate() {
            let qty = line.qty.parse(&format!("lines[{idx}].qty"))?;
            if qty <= Decimal::ZERO {
                return Err(SalesOrdersError::Validation(format!(
                    "lines[{idx}].qty must be positive"
                )));
            }
            let unit_price = line
                .unit_price
                .parse(&format!("lines[{idx}].unit_price"))?
                .round_dp(2);
            if unit_price < Decimal::ZERO {
                return Err(SalesOrdersError::Validation(format!(
                    "lines[{idx}].unit_price cannot be negative"
                )));
            }
            let raw_item_id = line
                .item_id
                .as_deref()
                .or(line.part_id.as_deref())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let description = line
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("From Estimate {est_id} (Line {})", idx + 1));
            out.push(NormalizedEstLine {
                raw_item_id,
                description,
                qty,
                unit: Unit::Ea,
                unit_price,
            });
        }
        out
    } else if let Some(ref sq) = existing_quote
        && !sq.data.lines.is_empty()
    {
        sq.data
            .lines
            .iter()
            .map(|l| NormalizedEstLine {
                raw_item_id: l
                    .item_id
                    .as_ref()
                    .map(|p| p.as_str().trim().to_string())
                    .unwrap_or_default(),
                description: l.description.clone(),
                qty: l.qty.max(Decimal::ONE),
                unit: l.unit,
                unit_price: l.unit_price.round_dp(2),
            })
            .collect()
    } else {
        return Err(SalesOrdersError::Validation(format!(
            "estimate '{est_id}' requires at least one line to convert to a sales order"
        )));
    };

    let mut so_master_lines: Vec<SalesOrderLineRecord> =
        Vec::with_capacity(normalized_inputs.len());
    for (idx, line) in normalized_inputs.into_iter().enumerate() {
        let raw_upper = line.raw_item_id.to_ascii_uppercase();
        let catalog_part = if !raw_upper.is_empty() && raw_upper != "SERVICE" {
            items_by_id
                .get(&raw_upper)
                .or_else(|| items_by_sku.get(&raw_upper))
                .cloned()
        } else {
            None
        };
        let item_id = match catalog_part {
            Some(found) => found,
            None => ensure_catalog_service_item()?,
        };
        so_master_lines.push(SalesOrderLineRecord {
            line_no: (idx + 1) as u32,
            item_id,
            description: line.description,
            qty_ordered: line.qty,
            qty_shipped: Decimal::ZERO,
            unit: line.unit,
            unit_price: line.unit_price,
            requested_date: Some(requested_date),
            wbs_id: None,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        });
    }
    drop(ensure_catalog_service_item);

    let so_seq = db.next_sequence(&format!("SO-{}", company.as_str()))?;
    let so_id = format!("SO-{}-{so_seq:04}", today.format("%Y"));
    let customer_po = req
        .customer_po
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| Some(est_id.clone()));

    let so_record = SalesOrderRecord {
        id: so_id.clone(),
        company: company.clone(),
        plant_id: plant.clone(),
        customer_id: canonical_customer_id.clone(),
        customer_po: customer_po.clone(),
        order_date: today,
        requested_date: Some(requested_date),
        currency,
        payment_terms_days: resolved_customer
            .as_ref()
            .map(|c| c.payment_terms_days)
            .unwrap_or(30),
        bill_to: resolved_customer
            .as_ref()
            .and_then(|c| c.billing_address.clone()),
        ship_to: resolved_customer
            .as_ref()
            .and_then(|c| c.shipping_address.clone()),
        status: MasterSalesOrderStatus::Confirmed,
        lines: so_master_lines.clone(),
        delivery_block: resolved_customer
            .as_ref()
            .and_then(|c| c.delivery_block.clone()),
        billing_block: resolved_customer
            .as_ref()
            .and_then(|c| c.billing_block.clone()),
        credit_status: resolved_customer
            .as_ref()
            .and_then(|c| c.credit_hold.then(|| "blocked".to_string())),
        partners: None,
        notes: Vec::new(),
    };

    let mirrored_quote_lines: Vec<QuoteLineRecord> = so_master_lines
        .iter()
        .map(|l| QuoteLineRecord {
            line_no: l.line_no,
            item_id: Some(l.item_id.clone()),
            description: l.description.clone(),
            qty: l.qty_ordered,
            unit: l.unit,
            unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            taxable: true,
            configuration_json: None,
            configured_sku: None,
            configured_file_id: None,
            is_configured_mto: false,
            configured_bom_json: None,
            configured_routing_json: None,
        })
        .collect();

    let converted_at = Utc::now();
    db.with_writer_tx(|tx| {
        if let Some(mut sq) = MasterStore::get::<QuoteEstimateRecord>(tx, &est_id)? {
            if sq.data.company == company {
                if sq.data.status == QuoteStatus::Converted || sq.data.converted_so_id.is_some() {
                    return Err(ErpError::ConcurrencyConflict {
                        aggregate: format!("quote:{est_id}"),
                        expected: existing_quote.as_ref().map_or(0, |q| q.version),
                        actual: sq.version,
                    });
                }
                MasterStore::create(tx, &so_record)?;
                sq.data.status = QuoteStatus::Converted;
                sq.data.converted_so_id = Some(so_id.clone());
                if sq.data.approved_at.is_none() {
                    sq.data.approved_at = Some(converted_at);
                }
                MasterStore::update(tx, &sq.data, sq.version)?;
            } else {
                MasterStore::create(tx, &so_record)?;
            }
        } else {
            MasterStore::create(tx, &so_record)?;
            let quote_rec = QuoteEstimateRecord {
                id: est_id.clone(),
                company: company.clone(),
                customer_id: canonical_customer_id.clone(),
                quote_date: today,
                valid_until: Some(requested_date),
                title: format!("Estimate {est_id}"),
                mode: QuoteMode::StandardLines,
                lines: mirrored_quote_lines.clone(),
                qty_options: Vec::new(),
                tax_amount: Decimal::ZERO,
                status: QuoteStatus::Converted,
                converted_invoice_ids: Vec::new(),
                converted_so_id: Some(so_id.clone()),
                approval_token: None,
                approved_at: Some(converted_at),
                notes: customer_name_hint.map(|n| format!("Customer: {n}")),
            };
            MasterStore::create(tx, &quote_rec)?;
        }
        Ok(())
    })
    .map_err(|e| match e {
        ErpError::ConcurrencyConflict { .. } => SalesOrdersError::Conflict(format!(
            "estimate '{est_id}' was concurrently modified or already converted"
        )),
        other => SalesOrdersError::Erp(other),
    })?;

    let so_domain_lines: Vec<SalesOrderLine> = so_master_lines
        .iter()
        .map(|l| SalesOrderLine {
            line_no: l.line_no,
            part_id: l.item_id.clone(),
            description: l.description.clone(),
            ordered_qty: l.qty_ordered,
            allocated_qty: Decimal::ZERO,
            shipped_qty: Decimal::ZERO,
            invoiced_qty: Decimal::ZERO,
            unit: l.unit,
            list_unit_price: l.unit_price,
            discount_pct: Decimal::ZERO,
            net_unit_price: l.unit_price,
            line_total: (l.qty_ordered * l.unit_price).round_dp(2),
            commodity_code: None,
            wbs_id: None,
            source_plant: Some(plant.clone()),
            fulfillment_path: None,
            promised_date: Some(requested_date),
        })
        .collect();

    let domain_so = SalesOrder::create(
        &so_id,
        company.clone(),
        plant.clone(),
        canonical_customer_id.clone(),
        Some(est_id.clone()),
        customer_po,
        currency,
        currency,
        Decimal::ONE,
        today,
        requested_date,
        so_domain_lines,
        None,
        caller.actor,
        db,
        "ops-estimates",
    )?;

    let service_item_id_str = ensured_service_item_id
        .as_ref()
        .map(|p| p.as_str().to_string());

    let est_converted_ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &caller.actor.id,
        "ops-estimates",
        "books_estimate",
        &est_id,
        "books.estimate_converted",
        json!({
            "estimate_id": &est_id,
            "sales_order_id": &so_id,
            "customer_id": canonical_customer_id.as_str(),
            "service_item_id": &service_item_id_str,
        }),
    );
    let crm_converted_ev = build_quote_converted_lifecycle_event(
        &company,
        &caller.actor.id,
        "ops-estimates",
        &est_id,
        &prior_lifecycle_status,
        &so_id,
        converted_at,
    );
    db.append(&[est_converted_ev, crm_converted_ev])?;

    let event = json!({
        "kind": "quote.awarded",
        "company": company.as_str(),
        "quote_id": &est_id,
        "estimate_id": &est_id,
        "sales_order_id": &so_id,
        "service_item_id": &service_item_id_str,
        "actor": &caller.actor.id,
    });
    Ok(SalesOrdersOutcome::with_event(
        json!({
            "sales_order": so_record,
            "sales_order_record": so_record,
            "domain_sales_order": domain_so,
            "service_item_id": service_item_id_str,
            "estimate_id": est_id,
        }),
        event,
    ))
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{Actor, CompanyCode, EventFilter};
    use chrono::NaiveDate;

    use super::*;

    fn seed_estimate_db() -> TenantDb {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let plant: PlantRecord = serde_json::from_value(json!({
            "plant_id": "P100",
            "company": "US01",
            "name": "Primary Plant",
            "country_iso2": "US",
            "timezone": "America/Chicago",
            "calendar_code": "US-STD"
        }))
        .expect("plant");
        let customer: CustomerRecord = serde_json::from_value(json!({
            "id": "CUST-EST-1",
            "company": "US01",
            "code": "CEST1",
            "name": "Midwest Hydraulics"
        }))
        .expect("customer");
        let item: ItemRecord = serde_json::from_value(json!({
            "id": "PART-EST-1",
            "company": "US01",
            "sku": "PART-EST-1",
            "name": "Hydraulic Block",
            "kind": ItemKind::Manufactured,
            "base_unit": Unit::Ea,
            "standard_unit_cost_6dp": "50.00",
            "default_sell_price": "150.00"
        }))
        .expect("item");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &plant)?;
            MasterStore::create(tx, &customer)?;
            MasterStore::create(tx, &item)?;
            Ok(())
        })
        .expect("seed estimate db");
        db
    }

    fn seed_master_quote(
        db: &TenantDb,
        id: &str,
        status: QuoteStatus,
        valid_until: Option<NaiveDate>,
        converted_so_id: Option<&str>,
    ) {
        let quote: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": id,
            "company": "US01",
            "customer_id": "CUST-EST-1",
            "quote_date": bomcad_erp_core::calendar::business_date(Utc::now(), None),
            "valid_until": valid_until,
            "title": format!("Estimate {id}"),
            "status": status,
            "converted_so_id": converted_so_id,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-EST-1",
                "description": "Hydraulic Block",
                "qty": "4",
                "unit": Unit::Ea,
                "unit_price": "150.00",
                "line_total": "600.00"
            }]
        }))
        .expect("quote record");
        db.with_writer_tx(|tx| {
            MasterStore::create(tx, &quote)?;
            Ok(())
        })
        .expect("insert quote");
    }

    fn sales_rep_actor() -> Actor {
        Actor {
            id: "shari".to_string(),
            display_name: "Shari Sales".to_string(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: Vec::new(),
        }
    }

    fn sample_convert_req() -> ConvertEstimateToSalesOrderRequest {
        ConvertEstimateToSalesOrderRequest {
            utc_offset_minutes: None,
            company: Some("US01".to_string()),
            plant: Some("P100".to_string()),
            customer_id: Some("CUST-EST-1".to_string()),
            customer_name: None,
            currency: Some("USD".to_string()),
            requested_ship_date: None,
            customer_po: Some("PO-EST-1".to_string()),
            lines: vec![ConvertEstimateLineInput {
                item_id: Some("PART-EST-1".to_string()),
                part_id: None,
                description: Some("Hydraulic Block".to_string()),
                qty: FlexDec::Int(4),
                unit_price: FlexDec::Int(150),
            }],
        }
    }

    #[test]
    fn convert_estimate_rejects_expired_declined_superseded_and_converted_without_creating_so() {
        let db = seed_estimate_db();
        let company = CompanyCode::new("US01");
        let today = bomcad_erp_core::calendar::business_date(Utc::now(), None);
        let past = today - chrono::Duration::days(2);
        let future = today + chrono::Duration::days(20);

        seed_master_quote(&db, "EST-EXP-MASTER", QuoteStatus::Sent, Some(past), None);
        seed_master_quote(&db, "EST-DECL-MASTER", QuoteStatus::Declined, Some(future), None);
        seed_master_quote(&db, "EST-SUPER-CRM", QuoteStatus::Sent, Some(future), None);
        seed_master_quote(&db, "EST-EXP-CRM", QuoteStatus::Declined, Some(future), None);
        seed_master_quote(
            &db,
            "EST-CONV-MASTER",
            QuoteStatus::Sent,
            Some(future),
            Some("SO-EXISTING-1"),
        );

        db.append(&[
            EventEnvelope::new(
                company.clone(),
                None,
                "shari",
                "crm",
                "crm_quote_lifecycle",
                "EST-SUPER-CRM",
                "crm.quote_revised",
                json!({
                    "base_quote_id": "EST-SUPER-CRM",
                    "previous_quote_id": "EST-SUPER-CRM",
                    "new_quote_id": "EST-SUPER-CRM-R2",
                    "revision_number": 2
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                None,
                "shari",
                "crm",
                "crm_quote_lifecycle",
                "EST-EXP-CRM",
                "crm.quote_lifecycle_changed",
                json!({
                    "quote_id": "EST-EXP-CRM",
                    "from_status": "sent",
                    "to_status": "expired"
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                None,
                "shari",
                "books",
                "books_estimate",
                "EST-BOOKS-EXP",
                "books.estimate_created",
                json!({
                    "estimate_id": "EST-BOOKS-EXP",
                    "valid_until": past.format("%Y-%m-%d").to_string(),
                    "status": "open"
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                None,
                "shari",
                "books",
                "books_estimate",
                "EST-BOOKS-VOID",
                "books.estimate_created",
                json!({
                    "estimate_id": "EST-BOOKS-VOID",
                    "valid_until": future.format("%Y-%m-%d").to_string(),
                    "status": "void"
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                None,
                "shari",
                "books",
                "books_estimate",
                "EST-BOOKS-DECL",
                "books.estimate_created",
                json!({
                    "estimate_id": "EST-BOOKS-DECL",
                    "valid_until": future.format("%Y-%m-%d").to_string(),
                    "status": "declined"
                }),
            ),
            EventEnvelope::new(
                company.clone(),
                None,
                "shari",
                "books",
                "books_estimate",
                "EST-BOOKS-CONV",
                "books.estimate_converted",
                json!({
                    "estimate_id": "EST-BOOKS-CONV",
                    "invoice_id": "INV-2026-0001"
                }),
            ),
        ])
        .expect("seed lifecycle events");

        let rep = sales_rep_actor();
        let caller = SalesOrdersCaller {
            actor: &rep,
            is_agent: false,
        };

        for id in ["EST-EXP-MASTER", "EST-EXP-CRM", "EST-BOOKS-EXP"] {
            let err = convert_estimate_to_sales_order(&db, caller, id, sample_convert_req())
                .expect_err("expired estimate rejected");
            assert!(
                matches!(err, SalesOrdersError::Validation(ref m) if m.contains("expired")),
                "expected Validation for {id}, got {err:?}"
            );
        }

        for id in [
            "EST-DECL-MASTER",
            "EST-SUPER-CRM",
            "EST-CONV-MASTER",
            "EST-BOOKS-VOID",
            "EST-BOOKS-DECL",
            "EST-BOOKS-CONV",
        ] {
            let err = convert_estimate_to_sales_order(&db, caller, id, sample_convert_req())
                .expect_err("non-convertible estimate rejected");
            assert!(
                matches!(err, SalesOrdersError::Conflict(_)),
                "expected Conflict for {id}, got {err:?}"
            );
        }

        let created_orders =
            list_all_master::<SalesOrderRecord>(&db, &company).expect("list sales orders");
        assert!(
            created_orders.is_empty(),
            "rejected estimates created sales orders: {created_orders:?}"
        );
        let so_events = db
            .query(&EventFilter {
                company: Some(company.clone()),
                aggregate_type: Some("so".to_string()),
                ..Default::default()
            })
            .expect("query so events");
        assert!(so_events.is_empty(), "expected no so events: {so_events:?}");

        // Valid open estimate succeeds once and rejects immediate re-conversion with Conflict.
        seed_master_quote(&db, "EST-VALID-1", QuoteStatus::Sent, Some(future), None);
        let ok = convert_estimate_to_sales_order(&db, caller, "EST-VALID-1", sample_convert_req())
            .expect("valid estimate converts");
        assert_eq!(ok.data["estimate_id"], "EST-VALID-1");

        let dup_err =
            convert_estimate_to_sales_order(&db, caller, "EST-VALID-1", sample_convert_req())
                .expect_err("second conversion rejected");
        assert!(
            matches!(dup_err, SalesOrdersError::Conflict(_)),
            "expected Conflict on re-conversion, got {dup_err:?}"
        );
    }
}
