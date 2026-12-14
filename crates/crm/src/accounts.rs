use std::collections::BTreeMap;

use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore};
use bomcad_master::{CustomerRecord, MasterStore, PostalAddress};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::shared::{
    CRM_WRITER_ID, CrmContext, MemberInfo, ensure_scope, find_active_member, format_role_label,
    load_customer_for_company, resolve_company, resolve_member_display, trim_opt,
};

pub const AGG_CUSTOMER_OWNER: &str = "crm_customer_owner";
pub const EV_OWNER_ASSIGNED: &str = "crm.customer_owner_assigned";

pub const AGG_SHIP_TO: &str = "crm_ship_to";
pub const EV_SHIP_TO_UPSERTED: &str = "crm.ship_to_upserted";
pub const EV_SHIP_TO_DELETED: &str = "crm.ship_to_deleted";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CustomerOwnerAssignedPayload {
    pub customer_id: String,
    pub owner_user_id: String,
    pub owner_display_name: String,
    pub owner_email: String,
    pub assigned_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_by_display_name: Option<String>,
    pub assigned_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShipToRecord {
    pub id: String,
    pub customer_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub address: PostalAddress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_instructions: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub seeded_from_master: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ShipToDeletedPayload {
    id: String,
    customer_id: String,
    deleted_by: String,
    deleted_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct AssignCustomerOwnerRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub owner_user_id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct FlexAddressInput {
    #[serde(default, alias = "line1")]
    pub street: Option<String>,
    #[serde(default, alias = "line2")]
    pub street2: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default, alias = "zip")]
    pub postal_code: Option<String>,
    #[serde(default, alias = "country")]
    pub country_iso2: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertShipToRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub label: String,
    #[serde(default)]
    pub recipient_name: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub address: Option<FlexAddressInput>,
    #[serde(default, alias = "line1")]
    pub street: Option<String>,
    #[serde(default, alias = "line2")]
    pub street2: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default, alias = "zip")]
    pub postal_code: Option<String>,
    #[serde(default, alias = "country")]
    pub country_iso2: Option<String>,
    #[serde(default)]
    pub delivery_instructions: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

impl CrmEngine {
    pub fn get_customer_owner(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        company_opt: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company_opt)?;
        ensure_scope(ctx.actor, &company, None, "read_customer_owner")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let owner = load_customer_owner_state(db, &company, cust.id.as_str())?;

        match owner {
            Some(o) => Ok(hydrate_owner_json(&company, &cust, &o, ctx.members)),
            None => Ok(json!({
                "company": company.as_str(),
                "customer_id": cust.id.as_str(),
                "customer_name": cust.name,
                "owner_user_id": Value::Null,
                "owner_name": Value::Null,
                "owner_email": Value::Null,
            })),
        }
    }

    pub fn assign_customer_owner(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        req: AssignCustomerOwnerRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "assign_customer_owner")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        if req.owner_user_id.trim().is_empty() {
            return Err(ErpError::Validation("owner_user_id cannot be empty".into()));
        }
        let member = find_active_member(ctx.members, &req.owner_user_id)?;

        let payload = CustomerOwnerAssignedPayload {
            customer_id: cust.id.as_str().to_string(),
            owner_user_id: member.user_id.clone(),
            owner_display_name: member.display_name.clone(),
            owner_email: member.email.clone(),
            assigned_by: ctx.actor.id.clone(),
            assigned_by_display_name: Some(ctx.actor.display_name.clone()),
            assigned_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_CUSTOMER_OWNER,
            cust.id.as_str(),
            EV_OWNER_ASSIGNED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        Ok(hydrate_owner_json(&company, &cust, &payload, ctx.members))
    }

    pub fn list_customer_ship_to(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        company_opt: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company_opt)?;
        ensure_scope(ctx.actor, &company, None, "read_ship_to")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let (locations, _) = load_customer_ship_to_locations(db, &company, &cust)?;
        let owner = load_customer_owner_state(db, &company, cust.id.as_str())?
            .map(|o| hydrate_owner_json(&company, &cust, &o, ctx.members));

        Ok(json!({
            "company": company.as_str(),
            "customer_id": cust.id.as_str(),
            "customer_name": cust.name,
            "account_owner": owner,
            "total": locations.len(),
            "locations": locations,
        }))
    }

    pub fn create_customer_ship_to(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        req: UpsertShipToRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "manage_ship_to")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let label = req.label.trim().to_string();
        if label.is_empty() {
            return Err(ErpError::Validation("ship-to label cannot be empty".into()));
        }
        let address = resolve_postal_address(&req)?;

        let (existing_locs, has_events) = load_customer_ship_to_locations(db, &company, &cust)?;
        let is_default = req.is_default.unwrap_or(existing_locs.is_empty());

        let now = Utc::now();
        let mut events_to_append: Vec<EventEnvelope> = Vec::new();

        if !has_events
            && let Some(seeded) = existing_locs.first()
            && seeded.seeded_from_master
        {
            let mut materialized = seeded.clone();
            materialized.seeded_from_master = false;
            if is_default {
                materialized.is_default = false;
            }
            materialized.updated_at = now;
            events_to_append.push(EventEnvelope::new(
                company.clone(),
                None,
                &ctx.actor.id,
                CRM_WRITER_ID,
                AGG_SHIP_TO,
                cust.id.as_str(),
                EV_SHIP_TO_UPSERTED,
                serde_json::to_value(&materialized)?,
            ));
        }

        let seq = db.next_sequence(&format!("SHIPTO-{}", company.as_str()))?;
        let loc_id = format!("LOC-{seq:05}");

        let record = ShipToRecord {
            id: loc_id,
            customer_id: cust.id.as_str().to_string(),
            label,
            recipient_name: trim_opt(req.recipient_name.as_deref()),
            phone: trim_opt(req.phone.as_deref()),
            email: trim_opt(req.email.as_deref()),
            address: address.clone(),
            delivery_instructions: trim_opt(req.delivery_instructions.as_deref()),
            is_default,
            seeded_from_master: false,
            updated_at: now,
        };

        events_to_append.push(EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_SHIP_TO,
            cust.id.as_str(),
            EV_SHIP_TO_UPSERTED,
            serde_json::to_value(&record)?,
        ));
        db.append(&events_to_append)?;

        if is_default {
            sync_customer_default_shipping_address(db, &company, cust.id.as_str(), Some(address))?;
        }

        let updated_cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let (locations, _) = load_customer_ship_to_locations(db, &company, &updated_cust)?;
        Ok(json!({
            "location": record,
            "locations": locations,
        }))
    }

    pub fn update_customer_ship_to(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        loc_id: &str,
        req: UpsertShipToRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "manage_ship_to")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let (existing_locs, _) = load_customer_ship_to_locations(db, &company, &cust)?;
        let prev = existing_locs
            .iter()
            .find(|l| l.id == loc_id.trim())
            .cloned()
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "ship-to location '{}' was not found for customer '{}'",
                    loc_id.trim(),
                    cust.id.as_str()
                ))
            })?;

        let label = req.label.trim().to_string();
        if label.is_empty() {
            return Err(ErpError::Validation("ship-to label cannot be empty".into()));
        }
        let address = resolve_postal_address(&req)?;
        let is_default = req.is_default.unwrap_or(prev.is_default);

        let updated_rec = ShipToRecord {
            id: prev.id,
            customer_id: cust.id.as_str().to_string(),
            label,
            recipient_name: trim_opt(req.recipient_name.as_deref()),
            phone: trim_opt(req.phone.as_deref()),
            email: trim_opt(req.email.as_deref()),
            address: address.clone(),
            delivery_instructions: trim_opt(req.delivery_instructions.as_deref()),
            is_default,
            seeded_from_master: false,
            updated_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_SHIP_TO,
            cust.id.as_str(),
            EV_SHIP_TO_UPSERTED,
            serde_json::to_value(&updated_rec)?,
        );
        db.append(&[ev])?;

        if is_default {
            sync_customer_default_shipping_address(db, &company, cust.id.as_str(), Some(address))?;
        }

        let updated_cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let (locations, _) = load_customer_ship_to_locations(db, &company, &updated_cust)?;
        Ok(json!({
            "location": updated_rec,
            "locations": locations,
        }))
    }

    pub fn delete_customer_ship_to(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        customer_id: &str,
        loc_id: &str,
        company_opt: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company_opt)?;
        ensure_scope(ctx.actor, &company, None, "manage_ship_to")?;

        let cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let (existing_locs, _) = load_customer_ship_to_locations(db, &company, &cust)?;
        let target = existing_locs
            .iter()
            .find(|l| l.id == loc_id.trim())
            .cloned()
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "ship-to location '{}' was not found for customer '{}'",
                    loc_id.trim(),
                    cust.id.as_str()
                ))
            })?;

        let now = Utc::now();
        let del_payload = ShipToDeletedPayload {
            id: target.id.clone(),
            customer_id: cust.id.as_str().to_string(),
            deleted_by: ctx.actor.id.clone(),
            deleted_at: now,
        };

        let mut events = vec![EventEnvelope::new(
            company.clone(),
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_SHIP_TO,
            cust.id.as_str(),
            EV_SHIP_TO_DELETED,
            serde_json::to_value(&del_payload)?,
        )];

        if target.is_default {
            if let Some(mut next_default) = existing_locs.into_iter().find(|l| l.id != target.id) {
                next_default.is_default = true;
                next_default.seeded_from_master = false;
                next_default.updated_at = now;
                let new_addr = next_default.address.clone();
                events.push(EventEnvelope::new(
                    company.clone(),
                    None,
                    &ctx.actor.id,
                    CRM_WRITER_ID,
                    AGG_SHIP_TO,
                    cust.id.as_str(),
                    EV_SHIP_TO_UPSERTED,
                    serde_json::to_value(&next_default)?,
                ));
                db.append(&events)?;
                sync_customer_default_shipping_address(
                    db,
                    &company,
                    cust.id.as_str(),
                    Some(new_addr),
                )?;
            } else {
                db.append(&events)?;
                sync_customer_default_shipping_address(db, &company, cust.id.as_str(), None)?;
            }
        } else {
            db.append(&events)?;
        }

        let updated_cust = load_customer_for_company(db, &company, customer_id, false)?.data;
        let (locations, _) = load_customer_ship_to_locations(db, &company, &updated_cust)?;
        Ok(json!({
            "deleted_id": target.id,
            "locations": locations,
        }))
    }
}

pub(crate) fn load_customer_owner_state(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
) -> ErpResult<Option<CustomerOwnerAssignedPayload>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_CUSTOMER_OWNER.to_string()),
        aggregate_id: Some(customer_id.to_string()),
        event_type: Some(EV_OWNER_ASSIGNED.to_string()),
        ..Default::default()
    })?;
    let mut latest = None;
    for ev in events {
        if let Ok(p) = serde_json::from_value::<CustomerOwnerAssignedPayload>(ev.payload) {
            latest = Some(p);
        }
    }
    Ok(latest)
}

pub(crate) fn hydrate_owner_json(
    company: &CompanyCode,
    customer: &CustomerRecord,
    owner: &CustomerOwnerAssignedPayload,
    members: &[MemberInfo],
) -> Value {
    let member_opt = members.iter().find(|m| m.user_id == owner.owner_user_id);
    let (owner_name, owner_email) =
        resolve_member_display(members, &owner.owner_user_id, Some(&owner.owner_display_name));
    let (assigned_by_name, _) = resolve_member_display(
        members,
        &owner.assigned_by,
        owner.assigned_by_display_name.as_deref(),
    );
    let role_labels: Vec<&'static str> = member_opt
        .map(|m| m.roles.iter().copied().map(format_role_label).collect())
        .unwrap_or_default();
    let primary_role = role_labels.first().copied();

    json!({
        "company": company.as_str(),
        "customer_id": customer.id.as_str(),
        "customer_name": customer.name,
        "owner_user_id": owner.owner_user_id,
        "owner_name": owner_name,
        "owner_email": owner_email.unwrap_or_else(|| owner.owner_email.clone()),
        "owner_role": primary_role,
        "owner_role_labels": role_labels,
        "assigned_by": owner.assigned_by,
        "assigned_by_name": assigned_by_name,
        "assigned_at": owner.assigned_at,
    })
}

pub(crate) fn load_customer_ship_to_locations(
    db: &TenantDb,
    company: &CompanyCode,
    customer: &CustomerRecord,
) -> ErpResult<(Vec<ShipToRecord>, bool)> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_SHIP_TO.to_string()),
        aggregate_id: Some(customer.id.as_str().to_string()),
        ..Default::default()
    })?;

    let has_events = !events.is_empty();
    let mut map: BTreeMap<String, ShipToRecord> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_SHIP_TO_UPSERTED => {
                if let Ok(rec) = serde_json::from_value::<ShipToRecord>(ev.payload) {
                    if rec.is_default {
                        for existing in map.values_mut() {
                            existing.is_default = false;
                        }
                    }
                    map.insert(rec.id.clone(), rec);
                }
            }
            EV_SHIP_TO_DELETED => {
                if let Ok(p) = serde_json::from_value::<ShipToDeletedPayload>(ev.payload) {
                    map.remove(&p.id);
                }
            }
            _ => {}
        }
    }

    if !has_events
        && let Some(ref addr) = customer.shipping_address
        && (!addr.street.trim().is_empty() || !addr.city.trim().is_empty())
    {
        map.insert(
            "PRIMARY".to_string(),
            ShipToRecord {
                id: "PRIMARY".to_string(),
                customer_id: customer.id.as_str().to_string(),
                label: "Primary Shipping Address".to_string(),
                recipient_name: Some(customer.name.clone()),
                phone: customer.phone.clone(),
                email: customer.email.clone(),
                address: addr.clone(),
                delivery_instructions: None,
                is_default: true,
                seeded_from_master: true,
                updated_at: Utc::now(),
            },
        );
    }

    let mut list: Vec<ShipToRecord> = map.into_values().collect();
    list.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.id.cmp(&b.id)));
    Ok((list, has_events))
}

fn resolve_postal_address(req: &UpsertShipToRequest) -> ErpResult<PostalAddress> {
    let nested = req.address.as_ref();
    let street = trim_opt(nested.and_then(|a| a.street.as_deref()).or(req.street.as_deref()))
        .unwrap_or_default();
    let street2 = trim_opt(nested.and_then(|a| a.street2.as_deref()).or(req.street2.as_deref()));
    let city = trim_opt(nested.and_then(|a| a.city.as_deref()).or(req.city.as_deref()))
        .unwrap_or_default();
    let state = trim_opt(nested.and_then(|a| a.state.as_deref()).or(req.state.as_deref()))
        .unwrap_or_default();
    let postal_code = trim_opt(
        nested
            .and_then(|a| a.postal_code.as_deref())
            .or(req.postal_code.as_deref()),
    )
    .unwrap_or_default();
    let country_iso2 = trim_opt(
        nested
            .and_then(|a| a.country_iso2.as_deref())
            .or(req.country_iso2.as_deref()),
    )
    .unwrap_or_else(|| "US".to_string());

    if street.is_empty() || city.is_empty() {
        return Err(ErpError::Validation(
            "ship-to address requires at least a street and city".into(),
        ));
    }

    Ok(PostalAddress {
        street,
        street2,
        city,
        state,
        postal_code,
        country_iso2,
    })
}

fn sync_customer_default_shipping_address(
    db: &TenantDb,
    company: &CompanyCode,
    customer_id: &str,
    new_addr: Option<PostalAddress>,
) -> ErpResult<()> {
    db.with_writer_tx(|tx| {
        if let Some(mut stored) = MasterStore::get::<CustomerRecord>(tx, customer_id)?
            && stored.data.company == *company
        {
            stored.data.shipping_address = new_addr;
            let _ = MasterStore::update(tx, &stored.data, stored.version)?;
        }
        Ok(())
    })
}
