//! Keep the salesperson who sent the offer separate from whoever recorded the reply.
use super::*;

#[derive(Default)]
pub(super) struct History {
    pub status: String,
    pub customer_po: Option<String>,
    pub sent_by: Option<String>,
}

pub(super) fn read(db: &TenantDb, company: &CompanyCode) -> ErpResult<BTreeMap<String, History>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(CRM_QUOTE_LIFECYCLE_AGG.to_string()),
        ..Default::default()
    })?;
    let mut quotes = BTreeMap::<String, History>::new();
    for event in events {
        let field = |key: &str| {
            event.payload[key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        match event.event_type.as_str() {
            CRM_EV_QUOTE_REVISED => {
                for (key, status) in [
                    ("previous_quote_id", "superseded"),
                    ("new_quote_id", "draft"),
                ] {
                    if let Some(id) = field(key) {
                        quotes.entry(id.into()).or_default().status = status.into();
                    }
                }
            }
            CRM_EV_QUOTE_LIFECYCLE_CHANGED => {
                if let (Some(id), Some(status)) = (field("quote_id"), field("to_status")) {
                    let row = quotes.entry(id.into()).or_default();
                    row.status = status.to_ascii_lowercase();
                    if row.status == "sent" {
                        row.sent_by = Some(event.actor_id.clone());
                    }
                    if row.status == "accepted" {
                        row.customer_po = field("customer_po").map(String::from);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(quotes)
}
