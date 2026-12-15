use super::*;
use crate::accounts::small_biz_accounts;
use bomcad_erp_core::CustomerId;
use bomcad_master::{
    CustomerProperty as MasterCustomerProperty, CustomerRecord as MasterCustomerRecord,
    MasterStore, PostalAddress,
};

fn default_terms_days() -> u16 {
    15
}

fn default_service_revenue_account() -> AccountCode {
    AccountCode::from(small_biz_accounts::SERVICE_REVENUE)
}

fn default_service_revenue_string() -> String {
    small_biz_accounts::SERVICE_REVENUE.to_string()
}

/// Serviceable property belonging to a local service customer (lawn care, snow removal, pest, HVAC, cleaning).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    ws.store().append(&[ev])?;
    sync_service_customer_to_master(ws, &customer);
    Ok(customer)
}

pub(super) fn prepare_customer(
    ws: &BooksWorkspace, req: UpsertServiceCustomerRequest, actor: &str,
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

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        actor,
        BOOKS_WRITER_ID,
        "books_service_customer",
        cid,
        "books.service_customer_upserted",
        serde_json::to_value(&customer)?,
    );
    Ok((customer, ev))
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

/// Writes the service customer into the shared customer record, keeping any address the record
/// already holds that the service customer does not.
pub(super) fn sync_service_customer_to_master(ws: &BooksWorkspace, cust: &ServiceCustomer) {
    let Some(tenant_db) = ws.tenant_db() else {
        return;
    };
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
    let mut rec = MasterCustomerRecord {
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
    let _ = tenant_db.with_writer_tx(|tx| {
        match MasterStore::get::<MasterCustomerRecord>(tx, &cust.customer_id)? {
            Some(existing) => {
                if rec.billing_address.is_none() {
                    rec.billing_address = existing.data.billing_address.clone();
                }
                rec.shipping_address = existing.data.shipping_address.clone();
                let _ = MasterStore::update(tx, &rec, existing.version)?;
            }
            None => {
                let _ = MasterStore::create(tx, &rec)?;
            }
        }
        Ok(())
    });
}

/// Lists all persisted local service customers ordered by `customer_id`.
pub fn list_service_customers(ws: &BooksWorkspace) -> ErpResult<Vec<ServiceCustomer>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_service_customer".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);
    let mut latest: BTreeMap<String, ServiceCustomer> = BTreeMap::new();
    for ev in events {
        if let Ok(c) = serde_json::from_value::<ServiceCustomer>(ev.payload) {
            latest.insert(c.customer_id.clone(), c);
        }
    }
    Ok(latest.into_values().collect())
}
