use bomcad_erp_core::{Actor, ErpError, ErpResult};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{
    CreateIssueRequest, Issue, IssueProject, TransitionIssueRequest, UpdateIssueRequest,
    WorkflowPreset,
};
use crate::store::format_utc;

const OFFER: &str = "purchase";
const LOG: &str = "purchase_log";
pub(crate) const MAX_CENTS: i64 = 99_999_999_999_999;

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    supplier: String,
    quote: String,
    account: String,
    currency: String,
    price_cents: i64,
    extras_cents: i64,
    terms: String,
}

fn total(offer: &Value, purpose: &str) -> ErpResult<i64> {
    let offer: Offer = serde_json::from_value(offer.clone())
        .map_err(|_| invalid("Enter the supplier, quote, terms, budget and price."))?;
    if purpose.trim().is_empty()
        || [&offer.supplier, &offer.quote, &offer.account, &offer.terms]
            .iter()
            .any(|s| s.trim().is_empty() || s.chars().count() > 2000)
    {
        return Err(invalid(
            "Give the purchase a purpose, supplier, quote, terms and budget.",
        ));
    }
    if !matches!(
        offer.currency.as_str(),
        "USD" | "CAD" | "EUR" | "GBP" | "AUD" | "NZD"
    ) {
        return Err(invalid("Choose a currency for the purchase and budget."));
    }
    if !(1..=MAX_CENTS).contains(&offer.price_cents)
        || !(0..=MAX_CENTS - offer.price_cents).contains(&offer.extras_cents)
    {
        return Err(invalid("Check the price and additional costs."));
    }
    Ok(offer.price_cents + offer.extras_cents)
}

pub(crate) fn check_submission(
    project: &IssueProject,
    request: &CreateIssueRequest,
) -> ErpResult<()> {
    if request.custom_fields.contains_key(LOG) {
        return Err(invalid("Only a purchase action can record a decision."));
    }
    let offer = request.custom_fields.get(OFFER);
    if offer.is_some() != project.workflow.follows(WorkflowPreset::Capex) {
        return Err(invalid(
            "Use a purchase request on a capital purchases board.",
        ));
    }
    if let Some(offer) = offer {
        total(offer, &request.description)?;
    }
    Ok(())
}

pub(crate) fn check_edit(issue: &Issue, request: &UpdateIssueRequest) -> ErpResult<()> {
    let fields = request
        .custom_fields
        .as_ref()
        .unwrap_or(&issue.custom_fields);
    if fields.get(LOG) != issue.custom_fields.get(LOG)
        || fields.contains_key(OFFER) != issue.custom_fields.contains_key(OFFER)
    {
        return Err(invalid(
            "The purchase and its decision history must stay on this ticket.",
        ));
    }
    let Some(offer) = fields.get(OFFER) else {
        return Ok(());
    };
    let purpose = request.description.as_ref().unwrap_or(&issue.description);
    if issue.status != "draft"
        && (issue.custom_fields[OFFER] != *offer
            || purpose != &issue.description
            || request
                .title
                .as_ref()
                .is_some_and(|title| *title != issue.title))
    {
        return Err(invalid(
            "Return or reopen this request before changing the purchase.",
        ));
    }
    total(offer, purpose)?;
    Ok(())
}

pub(crate) fn record(
    conn: &rusqlite::Connection,
    issue: &mut Issue,
    actor: &Actor,
    request: &TransitionIssueRequest,
    now: DateTime<Utc>,
) -> ErpResult<()> {
    let balance = request.budget_available_cents;
    if balance.is_some()
        && !(issue.custom_fields.contains_key(OFFER)
            && matches!(
                request.action.as_str(),
                "Verify budget" | "Approve purchase"
            ))
    {
        return Err(invalid(
            "Record the available amount when verifying the budget.",
        ));
    }
    let Some(offer) = issue.custom_fields.get(OFFER) else {
        return Ok(());
    };
    let amount = total(offer, &issue.description)?;
    let log = issue.custom_fields.get(LOG).and_then(Value::as_array);
    let last = log.and_then(|items| items.last());
    let mut revision = last
        .and_then(|entry| entry["revision"].as_u64())
        .unwrap_or(0);
    let action = request.action.as_str();
    if action == "Submit request" {
        revision += 1;
    }
    if action == "Verify budget" && !balance.is_some_and(|c| (amount..=MAX_CENTS).contains(&c)) {
        return Err(invalid(
            "Enter enough available funds to cover this quote or return the request.",
        ));
    }
    if matches!(action, "Approve purchase" | "Decline purchase")
        && !last.is_some_and(|entry| {
            entry["action"] == "Verify budget"
                && entry["offer"] == *offer
                && entry["title"] == issue.title
                && entry["purpose"] == issue.description
                && entry["balance"].as_i64().is_some_and(|c| c >= amount)
        })
    {
        return Err(invalid("Verify the budget for these terms first."));
    }
    let checked = crate::budgets::verify(conn, issue, offer, action, balance)?;
    let entry = json!({
        "revision": revision, "action": action, "by": actor.display_name, "actorId": actor.id,
        "at": format_utc(now), "note": request.comment.as_deref().unwrap_or_default().trim(),
        "offer": offer, "title": issue.title, "purpose": issue.description, "balance": checked,
    });
    issue
        .custom_fields
        .entry(LOG.into())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| invalid("The purchase history cannot be read."))?
        .push(entry);
    Ok(())
}
