//! Keep the salesperson who sent the offer separate from whoever recorded the reply.
use super::*;

#[derive(Default)]
pub(super) struct History {
    pub status: String,
    customer_po: Option<String>,
    sent_by: Option<String>,
    buyer_note: Option<String>,
    request: Option<String>,
    predecessor: Option<String>,
    replacement: Option<String>,
}

impl History {
    pub(super) fn describe(&self, row: &mut Value) {
        for (key, value) in [
            ("customer_po", &self.customer_po),
            ("sent_by", &self.sent_by),
            ("buyer_note", &self.buyer_note),
            ("customer_request", &self.request),
            ("previous_quote_id", &self.predecessor),
            ("superseded_by_quote_id", &self.replacement),
        ] {
            if let Some(value) = value {
                row[key] = json!(value);
            }
        }
    }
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
                if let (Some(prior), Some(next)) =
                    (field("previous_quote_id"), field("new_quote_id"))
                {
                    let previous = quotes.entry(prior.into()).or_default();
                    previous.status = "superseded".into();
                    previous.replacement = Some(next.into());
                    let revision = quotes.entry(next.into()).or_default();
                    revision.status = "draft".into();
                    revision.predecessor = Some(prior.into());
                    revision.request = field("customer_request").map(String::from);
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
                        row.buyer_note = field("notes").map(String::from);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(quotes)
}
