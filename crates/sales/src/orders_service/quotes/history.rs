//! Keep the salesperson who sent the offer separate from whoever recorded the reply.
use super::*;

#[derive(Default)]
pub(crate) struct History {
    pub(super) accepted_terms: Option<reply::AcceptedTerms>,
    pub status: String,
    accepted_at: Option<DateTime<Utc>>,
    customer_po: Option<String>,
    sent_by: Option<String>,
    buyer_note: Option<String>,
    request: Option<String>,
    predecessor: Option<String>,
    replacement: Option<String>,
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
            }
            _ => {}
        }
    }
    Ok(quotes)
}
