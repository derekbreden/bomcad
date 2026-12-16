use super::*;
use crate::accounts::{resolve_account_by_role, small_biz_accounts};
use bomcad_erp_core::CustomerId;
use bomcad_master::{
    CustomerProperty as MasterCustomerProperty, CustomerRecord as MasterCustomerRecord, ListQuery,
    MasterStore, PostalAddress,
};
use bomcad_platform_db::TenantDb;

pub(super) fn default_terms_days() -> u16 {
    15
}

fn default_service_revenue_account() -> AccountCode {
    AccountCode::from(small_biz_accounts::SERVICE_REVENUE)
}

fn default_service_revenue_string() -> String {
    small_biz_accounts::SERVICE_REVENUE.to_string()
}

/// Serviceable property belonging to a local service customer (lawn care, snow removal, pest, HVAC, cleaning).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ServiceProperty {
    pub property_id: String,
    pub label: String,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub lot_sqft: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_code: Option<String>,
    #[serde(default)]
    pub dog_warning: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_decimal_flex"
    )]
    pub mowing_height_in: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Persisted local service customer with nested service properties, revenue account, and tax defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCustomer {
    pub customer_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default)]
    pub sms_opt_in: bool,
    #[serde(default = "default_terms_days")]
    pub payment_terms_days: u16,
    #[serde(default)]
    pub tax_exempt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_cert_no: Option<String>,
    /// Default service revenue account (e.g. `"4300"` Mowing Service Revenue or `"4310"` Commercial/Snow).
    #[serde(default = "default_service_revenue_account")]
    pub default_revenue_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tax_zone: Option<String>,
    /// Where invoices and estimates go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<PostalAddress>,
    #[serde(default)]
    pub properties: Vec<ServiceProperty>,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertServiceCustomerRequest {
    pub customer_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default)]
    pub sms_opt_in: bool,
    #[serde(default = "default_terms_days")]
    pub payment_terms_days: u16,
    #[serde(default)]
    pub tax_exempt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_cert_no: Option<String>,
    #[serde(default = "default_service_revenue_string")]
    pub default_revenue_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tax_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<PostalAddress>,
    #[serde(default)]
    pub properties: Vec<ServiceProperty>,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Creates or updates a local service customer and their nested [`ServiceProperty`] list.
pub fn upsert_service_customer(
    ws: &BooksWorkspace,
    req: UpsertServiceCustomerRequest,
) -> ErpResult<ServiceCustomer> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.upsert_customer")?;
    let (customer, ev) = prepare_customer(ws, req, &actor.id)?;
    save_service(ws, Some((&customer, None)), None, &[], &[ev])?;
    Ok(customer)
}

pub(super) fn prepare_customer(
    ws: &BooksWorkspace,
    req: UpsertServiceCustomerRequest,
    actor: &str,
) -> ErpResult<(ServiceCustomer, EventEnvelope)> {
    let cid = req.customer_id.trim();
    let name = req.name.trim();
    if cid.is_empty() || name.is_empty() {
        return Err(ErpError::Validation(
            "customer_id and name must not be empty".into(),
        ));
    }
    let catalog = load_accounts_catalog(ws)?;
    let requested_rev = req.default_revenue_account.trim();
    let resolved_rev_code = if catalog.contains_key(&AccountCode::from(requested_rev)) {
        requested_rev.to_string()
    } else if requested_rev.is_empty() || requested_rev == small_biz_accounts::SERVICE_REVENUE {
        crate::accounts::resolve_account_in_catalog(
            &catalog,
            AccountRole::Revenue,
            small_biz_accounts::SERVICE_REVENUE,
        )
        .as_str()
        .to_string()
    } else {
        requested_rev.to_string()
    };
    let rev_acct = require_active_account(&catalog, &resolved_rev_code)?;

    let mut seen_props = BTreeSet::new();
    let mut norm_props = Vec::with_capacity(req.properties.len());
    for mut p in req.properties {
        p.property_id = p.property_id.trim().to_string();
        p.label = p.label.trim().to_string();
        if p.property_id.is_empty() || p.label.is_empty() {
            return Err(ErpError::Validation(
                "each service property requires non-empty property_id and label".into(),
            ));
        }
        if !seen_props.insert(p.property_id.clone()) {
            return Err(ErpError::Validation(format!(
                "duplicate property_id '{}' on customer '{cid}'",
                p.property_id
            )));
        }
        p.street = p.street.trim().to_string();
        p.city = p.city.trim().to_string();
        p.state = p.state.trim().to_ascii_uppercase();
        p.postal_code = p.postal_code.trim().to_string();
        p.gate_code = p
            .gate_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        p.tax_zone = p
            .tax_zone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase());
        p.notes = p
            .notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        norm_props.push(p);
    }

    let customer = ServiceCustomer {
        customer_id: cid.to_string(),
        name: name.to_string(),
        email: req
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        phone: req
            .phone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        sms_opt_in: req.sms_opt_in,
        payment_terms_days: req.payment_terms_days,
        tax_exempt: req.tax_exempt,
        exemption_cert_no: req
            .exemption_cert_no
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        default_revenue_account: rev_acct.code,
        default_tax_zone: req
            .default_tax_zone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase()),
        billing_address: req.billing_address.and_then(normalize_postal_address),
        properties: norm_props,
        active: req.active,
    };

    let ev = customer_event(ws, &customer, actor)?;
    Ok((customer, ev))
}

pub(super) fn customer_event(
    ws: &BooksWorkspace,
    customer: &ServiceCustomer,
    actor: &str,
) -> ErpResult<EventEnvelope> {
    Ok(EventEnvelope::new(
        ws.company().clone(),
        None,
        actor,
        BOOKS_WRITER_ID,
        "books_service_customer",
        &customer.customer_id,
        "books.service_customer_upserted",
        serde_json::to_value(customer)?,
    ))
}

/// A postal address with its fields trimmed, or `None` when it holds no street, city or postal
/// code.
fn normalize_postal_address(addr: PostalAddress) -> Option<PostalAddress> {
    let addr = PostalAddress {
        street: addr.street.trim().to_string(),
        street2: addr
            .street2
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        city: addr.city.trim().to_string(),
        state: addr.state.trim().to_ascii_uppercase(),
        postal_code: addr.postal_code.trim().to_string(),
        country_iso2: addr.country_iso2.trim().to_ascii_uppercase(),
    };
    (!addr.street.is_empty() || !addr.city.is_empty() || !addr.postal_code.is_empty())
        .then_some(addr)
}

pub(super) fn save_service(
    ws: &BooksWorkspace,
    account: Option<(&ServiceCustomer, Option<u64>)>,
    order: Option<&bomcad_master::StoredEntity<bomcad_master::SalesOrderRecord>>,
    expected: &[(&str, &str, u64)],
    events: &[EventEnvelope],
) -> ErpResult<()> {
    let Some(db) = ws.tenant_db() else {
        ws.store().append_expected_all(expected, events)?;
        return Ok(());
    };
    db.with_writer_tx(|tx| {
        if let Some((customer, version)) = account {
            save_customer(tx, ws, customer, version)?;
        }
        if let Some(order) = order {
            MasterStore::update(tx, &order.data, order.version)?;
        }
        TenantDb::append_expected_in_tx(tx, expected, events)?;
        Ok(())
    })
}

fn save_customer(
    tx: &rusqlite::Transaction<'_>,
    ws: &BooksWorkspace,
    cust: &ServiceCustomer,
    master_version: Option<u64>,
) -> ErpResult<()> {
    let props: Vec<MasterCustomerProperty> = cust
        .properties
        .iter()
        .map(|p| MasterCustomerProperty {
            property_id: p.property_id.clone(),
            label: p.label.clone(),
            street: p.street.clone(),
            city: p.city.clone(),
            state: p.state.clone(),
            postal_code: p.postal_code.clone(),
            lot_sqft: p.lot_sqft,
            gate_code: p.gate_code.clone(),
            dog_warning: p.dog_warning,
            mowing_height_in: p.mowing_height_in,
            tax_zone: p.tax_zone.clone(),
            notes: p.notes.clone(),
        })
        .collect();
    let existing = MasterStore::get::<MasterCustomerRecord>(tx, &cust.customer_id)?;
    let current = existing.as_ref().map_or(0, |row| row.version);
    if master_version.is_some_and(|v| v != current) {
        return Err(ErpError::Validation(
            "The customer changed. Refresh the job and choose the customer again.".into(),
        ));
    }
    if let Some(row) = existing {
        if row.company != *ws.company() || row.status == "archived" {
            return Err(ErpError::Validation(
                "Choose an active customer in this company.".into(),
            ));
        }
        let mut record = row.data;
        record.properties = props;
        if master_version.is_none() {
            record.name = cust.name.clone();
            record.email = cust.email.clone();
            record.phone = cust.phone.clone();
            record.sms_opt_in = cust.sms_opt_in;
            record.billing_address = cust.billing_address.clone().or(record.billing_address);
            record.payment_terms_days = cust.payment_terms_days;
            record.tax_exempt = cust.tax_exempt;
            record.exemption_cert_no = cust.exemption_cert_no.clone();
        }
        MasterStore::update(tx, &record, current)?;
    } else {
        let record = MasterCustomerRecord {
            id: CustomerId::new(cust.customer_id.clone()),
            company: ws.company().clone(),
            code: cust.customer_id.clone(),
            name: cust.name.clone(),
            email: cust.email.clone(),
            phone: cust.phone.clone(),
            sms_opt_in: cust.sms_opt_in,
            billing_address: cust.billing_address.clone(),
            shipping_address: None,
            payment_terms_days: cust.payment_terms_days,
            credit_limit: None,
            tax_exempt: cust.tax_exempt,
            exemption_cert_no: cust.exemption_cert_no.clone(),
            saved_payment_ref: None,
            properties: props,
            credit_hold: false,
            delivery_block: None,
            billing_block: None,
            contacts: Vec::new(),
            customer_tier: None,
            price_list_id: None,
        };

        MasterStore::create(tx, &record)?;
    }
    Ok(())
}

pub(super) struct CustomerAccount {
    pub customer: ServiceCustomer,
    pub event_count: u64,
    pub master_version: u64,
}

pub(super) fn customer_accounts(
    ws: &BooksWorkspace,
) -> ErpResult<BTreeMap<String, CustomerAccount>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_service_customer".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut accounts: BTreeMap<String, CustomerAccount> = BTreeMap::new();
    for ev in events {
        let customer: ServiceCustomer = serde_json::from_value(ev.payload)?;
        let id = customer.customer_id.clone();
        let event_count = accounts.get(&id).map_or(1, |entry| entry.event_count + 1);
        accounts.insert(
            id,
            CustomerAccount {
                customer,
                event_count,
                master_version: 0,
            },
        );
    }
    let Some(db) = ws.tenant_db() else {
        return Ok(accounts);
    };
    let revenue = resolve_account_by_role(
        ws,
        AccountRole::Revenue,
        small_biz_accounts::SERVICE_REVENUE,
    )?;
    db.with_reader(|conn| {
        let mut query = ListQuery {
            company: Some(ws.company().as_str().to_owned()),
            include_archived: true,
            limit: Some(1000),
            ..ListQuery::default()
        };
        loop {
            let page = MasterStore::list::<MasterCustomerRecord>(conn, &query)?;
            if page.items.is_empty() {
                break;
            }
            query.offset += page.items.len();
            for row in page.items {
                let record = row.data;
                let id = record.id.as_str().to_owned();
                let service = accounts.remove(&id);
                let active =
                    row.status != "archived" && service.as_ref().is_none_or(|s| s.customer.active);
                let event_count = service.as_ref().map_or(0, |s| s.event_count);
                let (default_revenue_account, default_tax_zone) = match service {
                    Some(s) => (
                        s.customer.default_revenue_account,
                        s.customer.default_tax_zone,
                    ),
                    None => (revenue.clone(), None),
                };
                let customer = ServiceCustomer {
                    customer_id: id.clone(),
                    name: record.name,
                    email: record.email,
                    phone: record.phone,
                    sms_opt_in: record.sms_opt_in,
                    payment_terms_days: record.payment_terms_days,
                    tax_exempt: record.tax_exempt,
                    exemption_cert_no: record.exemption_cert_no,
                    billing_address: record.billing_address,
                    properties: record
                        .properties
                        .into_iter()
                        .map(|p| ServiceProperty {
                            property_id: p.property_id,
                            label: p.label,
                            street: p.street,
                            city: p.city,
                            state: p.state,
                            postal_code: p.postal_code,
                            lot_sqft: p.lot_sqft,
                            gate_code: p.gate_code,
                            dog_warning: p.dog_warning,
                            mowing_height_in: p.mowing_height_in,
                            tax_zone: p.tax_zone,
                            notes: p.notes,
                        })
                        .collect(),
                    active,
                    default_revenue_account,
                    default_tax_zone,
                };
                accounts.insert(
                    id,
                    CustomerAccount {
                        customer,
                        event_count,
                        master_version: row.version,
                    },
                );
            }
            if query.offset as u64 >= page.total {
                break;
            }
        }
        Ok(accounts)
    })
}

pub fn list_service_customers(ws: &BooksWorkspace) -> ErpResult<Vec<ServiceCustomer>> {
    Ok(customer_accounts(ws)?
        .into_values()
        .map(|entry| entry.customer)
        .collect())
}

impl ServiceCustomer {
    pub(super) fn service_location(&self, property_id: &str) -> String {
        let Some(site) = self
            .properties
            .iter()
            .find(|p| p.property_id == property_id)
        else {
            return String::new();
        };
        let join = |parts: &[&str], separator: &str| {
            parts
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(separator)
        };
        let region = join(&[&site.state, &site.postal_code], " ");
        let address = join(&[&site.street, &site.city, &region], ", ");
        let label = site.label.trim();
        if [site.street.trim(), &address, self.name.trim()].contains(&label) {
            address
        } else {
            join(&[label, &address], " · ")
        }
    }
}

pub(crate) fn service_location(
    ws: &BooksWorkspace,
    customer_id: &str,
    property_id: &str,
) -> ErpResult<String> {
    Ok(customer_accounts(ws)?
        .get(customer_id)
        .map(|a| a.customer.service_location(property_id))
        .unwrap_or_default())
}
