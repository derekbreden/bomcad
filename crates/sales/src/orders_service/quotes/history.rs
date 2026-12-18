//! What happened to each quote's current revision: who sent it, and the buyer's acceptance.
//! A revision starts the record again as a draft.
use super::*;
use super::lifecycle::{EV_ACCEPTED, EV_CONVERTED, EV_EXPIRED, EV_REVISED, EV_SENT, QUOTE_AGG};

#[derive(Default)]
pub(crate) struct History {
    pub(super) accepted_terms: Option<reply::AcceptedTerms>,
    pub status: String,
    accepted_at: Option<DateTime<Utc>>,
    pub(super) customer_po: Option<String>,
    sent_by: Option<String>,
    buyer_note: Option<String>,
    request: Option<String>,
}

impl History {
    /// The day the customer accepted, in the caller's time zone.
    pub(super) fn accepted_on(&self, utc_offset_minutes: Option<i16>) -> Option<NaiveDate> {
        self.accepted_at.map(|at| business_date(at, utc_offset_minutes))
    }

    pub(super) fn apply_to_order(
        &self,
        reference: &mut Option<String>,
        buyer: &mut CustomerRecord,
        currency: bomcad_erp_core::Currency,
    ) -> SalesOrdersResult<()> {
        if let Some(terms) = &self.accepted_terms {
            if terms.currency != currency {
                return Err(SalesOrdersError::Conflict(
                    "The company currency changed after acceptance. Confirm a new quote in the current currency.".into(),
                ));
            }
            if let Some(days) = terms.days {
                buyer.payment_terms_days = days;
            }
        }
        if let Some(po) = &self.customer_po {
            if reference.as_deref().is_some_and(|v| v.trim() != po) {
                return Err(SalesOrdersError::Validation(
                    "Keep the PO supplied with the acceptance.".into(),
                ));
            }
            *reference = Some(po.clone());
        }
        Ok(())
    }

    pub(super) fn describe(&self, row: &mut Value) {
        for (key, value) in [
            ("customer_po", &self.customer_po),
            ("sent_by", &self.sent_by),
            ("buyer_note", &self.buyer_note),
            ("customer_request", &self.request),
        ] {
            if let Some(value) = value {
                row[key] = json!(value);
            }
        }
    }
}

pub(super) fn read(db: &TenantDb, company: &CompanyCode) -> ErpResult<BTreeMap<String, History>> {
    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(QUOTE_AGG.to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|event| event.seq);
    let mut quotes = BTreeMap::<String, History>::new();
    for event in events {
        let field = |key: &str| {
            event.payload[key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        match event.event_type.as_str() {
            EV_REVISED => {
                quotes.insert(event.aggregate_id.clone(), History {
                    status: "draft".into(),
                    request: field("customer_request").map(String::from),
                    ..Default::default()
                });
            }
            EV_SENT | EV_ACCEPTED | EV_EXPIRED | EV_CONVERTED => {
                let Some(status) = field("to_status") else { continue };
                let row = quotes.entry(event.aggregate_id.clone()).or_default();
                row.status = status.to_ascii_lowercase();
                if row.status == "sent" {
                    row.sent_by = Some(event.actor_id.clone());
                }
                if row.status == "accepted" {
                    row.accepted_terms = event
                        .payload
                        .get("accepted_terms")
                        .filter(|t| !t.is_null())
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?;
                    row.customer_po = field("customer_po").map(String::from);
                    row.buyer_note = field("notes").map(String::from);
                    row.accepted_at = event.payload.get("occurred_at").cloned()
                        .and_then(|at| serde_json::from_value(at).ok());
                }
            }
            _ => {}
        }
    }
    Ok(quotes)
}
