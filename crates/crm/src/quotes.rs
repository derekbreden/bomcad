use std::collections::BTreeMap;

use bomcad_books::{de_decimal_flex, de_opt_decimal_flex};
use bomcad_erp_core::calendar::business_date;
use bomcad_erp_core::{
    Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, PartId, Unit,
};
use bomcad_master::{
    ListQuery, MasterStore, QuoteEstimateRecord, QuoteLineRecord, QuoteMode, QuoteStatus,
    StoredEntity,
};
use bomcad_platform_db::TenantDb;
use bomcad_sales::orders_service::quotes::reply;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::shared::{
    CRM_WRITER_ID, CrmContext, ensure_scope, fmt_2dp, parse_naive_date, round_2dp, trim_opt,
};

pub const AGG_QUOTE_LIFECYCLE: &str = "crm_quote_lifecycle";
pub const EV_QUOTE_REVISED: &str = "crm.quote_revised";
pub const EV_QUOTE_LIFECYCLE_CHANGED: &str = "crm.quote_lifecycle_changed";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QuoteRevisedEventPayload {
    base_quote_id: String,
    previous_quote_id: String,
    new_quote_id: String,
    revision_number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_request: Option<String>,
    revised_by: String,
    revised_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QuoteLifecycleEventPayload {
    quote_id: String,
    from_status: String,
    to_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipient_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    accepted_terms: Option<reply::AcceptedTerms>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    actor_id: String,
    occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
struct QuoteLifecycleMeta {
    lifecycle_status: Option<String>,
    revision_number: Option<u32>,
    base_quote_id: Option<String>,
    parent_quote_id: Option<String>,
    superseded_by_quote_id: Option<String>,
    sent_at: Option<DateTime<Utc>>,
    recipient_email: Option<String>,
    accepted_at: Option<DateTime<Utc>>,
    expired_at: Option<DateTime<Utc>>,
    superseded_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuoteLineOverrideInput {
    #[serde(default)]
    pub item_id: Option<String>,
    pub description: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub qty: Decimal,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub unit_price: Decimal,
    #[serde(default)]
    pub taxable: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReviseQuoteRequest {
    pub utc_offset_minutes: Option<i16>,
    pub offer_key: Option<String>,
    pub customer_request: Option<String>,
    pub proposed_lines: Option<Vec<QuoteLineRecord>>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub valid_until: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub tax_amount: Option<Decimal>,
    #[serde(default)]
    pub lines: Option<Vec<QuoteLineOverrideInput>>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct QuoteActionRequest {
    pub utc_offset_minutes: Option<i16>,
    pub offer_key: Option<String>,
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub recipient_email: Option<String>,
    #[serde(default)]
    pub customer_po: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub selected_qty: Option<Decimal>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// The day the customer accepted, when it was before today.
    #[serde(default)]
    pub accepted_on: Option<NaiveDate>,
}

fn accept_quantity(quote: &mut QuoteEstimateRecord, quantity: Option<Decimal>) -> ErpResult<()> {
    let builds = quote
        .qty_options
        .iter()
        .any(|option| option.batch.is_some());
    if !builds && quantity.is_none() {
        return Ok(());
    }
    let matches = quote
        .qty_options
        .iter()
        .filter(|o| Some(o.qty) == quantity)
        .count();
    if matches != 1 || quantity.is_none_or(|q| q <= Decimal::ZERO) {
        return Err(ErpError::Validation(
            "Choose the quantity the customer accepted from this quote.".into(),
        ));
    }
    if builds && (!quote.lines.is_empty() || quote.qty_options.iter().any(|o| o.batch.is_none())) {
        return Err(ErpError::Validation(
            "Check the build alternatives on this quote.".into(),
        ));
    }
    for option in &mut quote.qty_options {
        option.selected = Some(option.qty) == quantity;
        if option.selected
            && let Some(batch) = &option.batch
        {
            if batch.qty != option.qty
                || batch.unit_price != option.unit_price
                || batch.line_total != option.total_price
                || !option.setup_fee.is_zero()
            {
                return Err(ErpError::Validation(
                    "The quoted price and build no longer agree.".into(),
                ));
            }
            quote.lines.push(batch.clone());
        }
    }
    Ok(())
}

impl CrmEngine {
    pub fn get_quote_revisions(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        quote_id: &str,
        company: Option<&str>,
        utc_offset_minutes: Option<i16>,
    ) -> ErpResult<Value> {
        let today = business_date(Utc::now(), utc_offset_minutes);
        let target = load_quote_stored(db, ctx.actor, company, quote_id)?;
        let company = target.data.company.clone();
        ensure_scope(ctx.actor, &company, None, "read_quote_revisions")?;

        let lifecycle_map = load_quote_lifecycle_map(db, &company)?;
        let (inferred_base, _) = split_quote_revision(&target.data.id);
        let base_id = lifecycle_map
            .get(&target.data.id)
            .and_then(|m| m.base_quote_id.clone())
            .unwrap_or(inferred_base);

        let all_quotes = list_company_quotes(db, &company)?;
        let mut chain: Vec<(u32, QuoteEstimateRecord)> = Vec::new();
        for stored in all_quotes {
            let q = stored.data;
            let (q_base, q_rev) = split_quote_revision(&q.id);
            let meta = lifecycle_map.get(&q.id);
            let eff_base = meta
                .and_then(|m| m.base_quote_id.as_deref())
                .unwrap_or(q_base.as_str());
            if eff_base == base_id {
                let rev_no = meta.and_then(|m| m.revision_number).unwrap_or(q_rev);
                chain.push((rev_no, q));
            }
        }
        chain.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.id.cmp(&b.1.id)));

        let latest_revision_id = chain.last().map(|(_, q)| q.id.clone());
        let active_revision_id = chain
            .iter()
            .rev()
            .find(|(_, q)| {
                effective_quote_lifecycle_status(q, lifecycle_map.get(&q.id), today) != "superseded"
            })
            .map(|(_, q)| q.id.clone());

        let revisions: Vec<Value> = chain
            .iter()
            .map(|(rev_no, q)| {
                let meta = lifecycle_map.get(&q.id);
                let lc_status = effective_quote_lifecycle_status(q, meta, today);
                let subtotal = quote_subtotal(q);
                let grand_total = subtotal.map(|amount| round_2dp(amount + q.tax_amount));
                json!({
                    "quote_id": q.id,
                    "revision_number": rev_no,
                    "title": q.title,
                    "customer_id": q.customer_id.as_str(),
                    "quote_date": q.quote_date,
                    "valid_until": q.valid_until,
                    "master_status": q.status.as_str(),
                    "lifecycle_status": lc_status,
                    "subtotal": subtotal.map(fmt_2dp),
                    "option_count": q.qty_options.len(),
                    "tax_amount": fmt_2dp(q.tax_amount),
                    "grand_total": grand_total.map(fmt_2dp),
                    "parent_quote_id": meta.and_then(|m| m.parent_quote_id.as_deref()),
                    "superseded_by_quote_id": meta.and_then(|m| m.superseded_by_quote_id.as_deref()),
                    "sent_at": meta.and_then(|m| m.sent_at),
                    "recipient_email": meta.and_then(|m| m.recipient_email.as_deref()),
                    "accepted_at": meta.and_then(|m| m.accepted_at).or(q.approved_at),
                    "expired_at": meta.and_then(|m| m.expired_at),
                    "superseded_at": meta.and_then(|m| m.superseded_at),
                    "notes": q.notes,
                })
            })
            .collect();

        Ok(json!({
            "company": company.as_str(),
            "base_quote_id": base_id,
            "requested_quote_id": target.data.id,
            "latest_revision_id": latest_revision_id,
            "active_revision_id": active_revision_id,
            "total": revisions.len(),
            "revisions": revisions,
        }))
    }

    pub fn revise_quote(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        quote_id: &str,
        req: ReviseQuoteRequest,
    ) -> ErpResult<Value> {
        let source = load_quote_stored(db, ctx.actor, req.company.as_deref(), quote_id)?;
        let company = source.data.company.clone();
        ensure_scope(ctx.actor, &company, None, "revise_quote")?;

        let lifecycle_map = load_quote_lifecycle_map(db, &company)?;
        let today = business_date(Utc::now(), req.utc_offset_minutes);
        let current_status = effective_quote_lifecycle_status(
            &source.data,
            lifecycle_map.get(&source.data.id),
            today,
        );
        if current_status == "converted" {
            return Err(ErpError::Validation(
                "converted quotes are finalized and cannot be revised".into(),
            ));
        }
        if current_status == "accepted" {
            return Err(ErpError::Validation(
                "accepted quotes are finalized and cannot be revised".into(),
            ));
        }
        if current_status == "superseded" {
            return Err(ErpError::Validation(
                "this quote revision has already been superseded; revise the latest active revision"
                    .into(),
            ));
        }

        let (inferred_base, source_rev) = split_quote_revision(&source.data.id);
        let base_id = lifecycle_map
            .get(&source.data.id)
            .and_then(|m| m.base_quote_id.clone())
            .unwrap_or(inferred_base);

        let all_quotes = list_company_quotes(db, &company)?;
        let mut max_rev = source_rev;
        for s in &all_quotes {
            let (qb, qr) = split_quote_revision(&s.data.id);
            let eff_base = lifecycle_map
                .get(&s.data.id)
                .and_then(|m| m.base_quote_id.as_deref())
                .unwrap_or(qb.as_str());
            if eff_base == base_id {
                let r = lifecycle_map
                    .get(&s.data.id)
                    .and_then(|m| m.revision_number)
                    .unwrap_or(qr);
                if r > max_rev {
                    max_rev = r;
                }
            }
        }
        let next_rev = max_rev + 1;
        let new_quote_id = format!("{base_id}-R{next_rev}");

        let mut new_quote = source.data.clone();
        new_quote.id = new_quote_id;
        new_quote.status = QuoteStatus::Draft;
        new_quote.quote_date = today;
        new_quote.approved_at = None;
        new_quote.approval_token = None;
        new_quote.converted_so_id = None;
        new_quote.converted_invoice_ids.clear();
        if new_quote
            .qty_options
            .iter()
            .any(|option| option.batch.is_some())
        {
            if req.lines.is_some() || req.tax_amount.is_some_and(|amount| !amount.is_zero()) {
                return Err(ErpError::Validation(
                    "Reopen the build comparison to change quantities or prices.".into(),
                ));
            }
            new_quote.lines.clear();
        }
        for option in &mut new_quote.qty_options {
            option.selected = false;
        }

        if let Some(title) = trim_opt(req.title.as_deref()) {
            new_quote.title = title;
        }
        if let Some(notes) = req.notes {
            new_quote.notes = trim_opt(Some(&notes));
        }
        if let Some(vu_raw) = trim_opt(req.valid_until.as_deref()) {
            new_quote.valid_until = Some(parse_naive_date(&vu_raw, "valid_until")?);
        } else if new_quote.valid_until.is_some_and(|d| d < today) {
            new_quote.valid_until = Some(today + chrono::Duration::days(30));
        }
        if let Some(tax) = req.tax_amount {
            if tax < Decimal::ZERO {
                return Err(ErpError::Validation("tax_amount cannot be negative".into()));
            }
            new_quote.tax_amount = round_2dp(tax);
        }
        let customer_request = trim_opt(req.customer_request.as_deref());
        if req.proposed_lines.is_some() || req.offer_key.is_some() || customer_request.is_some() {
            let invalid = || {
                ErpError::Validation(
                    "Start the revised offer from a current customer reply.".into(),
                )
            };
            if current_status != "sent"
                || source.data.status != QuoteStatus::Sent
                || req.lines.is_some()
                || req.tax_amount.is_some()
                || customer_request.as_ref().is_none_or(|msg| msg.len() > 8192)
                || new_quote.valid_until.is_some_and(|d| d < today)
            {
                return Err(invalid());
            }
            reply::check_offer(
                db,
                &source.data,
                req.offer_key.as_deref().ok_or_else(invalid)?,
            )?;
            let lines = req.proposed_lines.ok_or_else(invalid)?;
            new_quote.lines = reply::proposed_lines(db, &source.data, lines, today)?;
            new_quote.mode = QuoteMode::StandardLines;
            new_quote.qty_options.clear();
        } else if let Some(line_overrides) = req.lines {
            if line_overrides.is_empty() {
                return Err(ErpError::Validation(
                    "quote lines override must contain at least one line".into(),
                ));
            }
            let mut rebuilt = Vec::with_capacity(line_overrides.len());
            for (idx, l) in line_overrides.into_iter().enumerate() {
                if l.qty <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "line {} qty must be greater than zero",
                        idx + 1
                    )));
                }
                if l.unit_price < Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "line {} unit_price cannot be negative",
                        idx + 1
                    )));
                }
                let unit = match trim_opt(l.unit.as_deref()) {
                    Some(raw) => Unit::parse(&raw)?,
                    None => Unit::Ea,
                };
                let line_total = round_2dp(l.qty * l.unit_price);
                rebuilt.push(QuoteLineRecord {
                    line_no: (idx as u32) + 1,
                    item_id: trim_opt(l.item_id.as_deref()).map(PartId::new),
                    description: l.description.trim().to_string(),
                    qty: l.qty,
                    unit,
                    unit_price: round_2dp(l.unit_price),
                    line_total,
                    taxable: l.taxable,
                    configuration_json: None,
                    configured_sku: None,
                    configured_file_id: None,
                    is_configured_mto: false,
                    configured_bom_json: None,
                    configured_routing_json: None,
                });
            }
            new_quote.lines = rebuilt;
        }

        let mut prior_quote = source.data.clone();
        prior_quote.status = QuoteStatus::Declined;

        let rev_payload = QuoteRevisedEventPayload {
            base_quote_id: base_id.clone(),
            previous_quote_id: source.data.id.clone(),
            new_quote_id: new_quote.id.clone(),
            customer_request,
            revision_number: next_rev,
            reason: trim_opt(req.reason.as_deref()),
            revised_by: ctx.actor.id.clone(),
            revised_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company,
            None,
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_QUOTE_LIFECYCLE,
            &base_id,
            EV_QUOTE_REVISED,
            serde_json::to_value(&rev_payload)?,
        );
        let saved_new = db.with_writer_tx(|tx| {
            MasterStore::update(tx, &prior_quote, source.version)?;
            let created = MasterStore::create(tx, &new_quote)?;
            TenantDb::append_events_in_tx(tx, &[ev])?;
            Ok(created.data)
        })?;

        Ok(json!({
            "previous_quote_id": source.data.id,
            "previous_lifecycle_status": "superseded",
            "revision_number": next_rev,
            "lifecycle_status": "draft",
            "quote": saved_new,
        }))
    }

    pub fn send_quote(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        quote_id: &str,
        req: QuoteActionRequest,
    ) -> ErpResult<Value> {
        let stored = load_quote_stored(db, ctx.actor, req.company.as_deref(), quote_id)?;
        let company = stored.data.company.clone();
        ensure_scope(ctx.actor, &company, None, "send_quote")?;

        let lifecycle_map = load_quote_lifecycle_map(db, &company)?;
        let today = business_date(Utc::now(), req.utc_offset_minutes);
        let current = effective_quote_lifecycle_status(
            &stored.data,
            lifecycle_map.get(&stored.data.id),
            today,
        );
        if current != "draft" {
            return Err(ErpError::Validation(format!(
                "only draft quotes can be sent (quote '{}' is currently '{}')",
                stored.data.id, current
            )));
        }

        if let Some(expected) = req.offer_key.as_deref() {
            reply::check_offer(db, &stored.data, expected)?;
        }
        let mut updated = stored.data.clone();
        updated.status = QuoteStatus::Sent;

        let now = Utc::now();
        let recipient_email = trim_opt(req.recipient_email.as_deref());
        let saved = save_transition(
            db,
            &company,
            &ctx.actor.id,
            &updated,
            stored.version,
            QuoteLifecycleEventPayload {
                quote_id: updated.id.clone(),
                from_status: current.to_string(),
                to_status: "sent".to_string(),
                customer_po: None,
                accepted_terms: None,
                recipient_email: recipient_email.clone(),
                notes: trim_opt(req.notes.as_deref()),
                actor_id: ctx.actor.id.clone(),
                occurred_at: now,
            },
        )?;

        Ok(json!({
            "quote_id": saved.id,
            "lifecycle_status": "sent",
            "sent_at": now,
            "recipient_email": recipient_email,
            "quote": saved,
        }))
    }

    pub fn accept_quote(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        quote_id: &str,
        req: QuoteActionRequest,
    ) -> ErpResult<Value> {
        let stored = load_quote_stored(db, ctx.actor, req.company.as_deref(), quote_id)?;
        let company = stored.data.company.clone();
        ensure_scope(ctx.actor, &company, None, "accept_quote")?;

        let lifecycle_map = load_quote_lifecycle_map(db, &company)?;
        let today = business_date(Utc::now(), req.utc_offset_minutes);
        let accepted_on = req.accepted_on.unwrap_or(today);
        if accepted_on > today {
            return Err(ErpError::Validation(
                "Choose the day the customer accepted: today or earlier.".into(),
            ));
        }
        if accepted_on < stored.data.quote_date {
            return Err(ErpError::Validation(format!(
                "Quote '{}' is dated {}. Choose that day or later for the acceptance.",
                stored.data.id, stored.data.quote_date
            )));
        }
        let current = effective_quote_lifecycle_status(
            &stored.data,
            lifecycle_map.get(&stored.data.id),
            accepted_on,
        );
        if current != "sent" {
            return Err(ErpError::Validation(format!(
                "only sent quotes can be accepted (quote '{}' is currently '{}')",
                stored.data.id, current
            )));
        }
        if let Some(valid_until) = stored.data.valid_until
            && valid_until < accepted_on
        {
            return Err(ErpError::Validation(format!(
                "quote '{}' expired on {valid_until} and cannot be accepted; create a new revision instead",
                stored.data.id
            )));
        }

        let now = accepted_at(accepted_on, today, req.utc_offset_minutes);
        let terms = reply::accepted_terms(db, &stored.data, req.offer_key.as_deref())?;
        let mut updated = stored.data.clone();
        accept_quantity(&mut updated, req.selected_qty)?;
        updated.status = QuoteStatus::Approved;
        updated.approved_at = Some(now);

        let saved = save_transition(
            db,
            &company,
            &ctx.actor.id,
            &updated,
            stored.version,
            QuoteLifecycleEventPayload {
                quote_id: updated.id.clone(),
                from_status: current.to_string(),
                to_status: "accepted".to_string(),
                customer_po: trim_opt(req.customer_po.as_deref()),
                accepted_terms: Some(terms),
                recipient_email: None,
                notes: trim_opt(req.notes.as_deref()),
                actor_id: ctx.actor.id.clone(),
                occurred_at: now,
            },
        )?;

        Ok(json!({
            "quote_id": saved.id,
            "lifecycle_status": "accepted",
            "accepted_at": now,
            "quote": saved,
        }))
    }

    pub fn expire_quote(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        quote_id: &str,
        req: QuoteActionRequest,
    ) -> ErpResult<Value> {
        let stored = load_quote_stored(db, ctx.actor, req.company.as_deref(), quote_id)?;
        let company = stored.data.company.clone();
        ensure_scope(ctx.actor, &company, None, "expire_quote")?;

        let lifecycle_map = load_quote_lifecycle_map(db, &company)?;
        let today = business_date(Utc::now(), req.utc_offset_minutes);
        let current = effective_quote_lifecycle_status(
            &stored.data,
            lifecycle_map.get(&stored.data.id),
            today,
        );
        if !matches!(current, "draft" | "sent") {
            return Err(ErpError::Validation(format!(
                "only draft or sent quotes can be expired (quote '{}' is currently '{}')",
                stored.data.id, current
            )));
        }

        if let Some(expected) = req.offer_key.as_deref() {
            reply::check_offer(db, &stored.data, expected)?;
        }
        let mut updated = stored.data.clone();
        updated.status = QuoteStatus::Declined;

        let now = Utc::now();
        let saved = save_transition(
            db,
            &company,
            &ctx.actor.id,
            &updated,
            stored.version,
            QuoteLifecycleEventPayload {
                quote_id: updated.id.clone(),
                from_status: current.to_string(),
                to_status: "expired".to_string(),
                customer_po: None,
                accepted_terms: None,
                recipient_email: None,
                notes: trim_opt(req.reason.as_deref()).or_else(|| trim_opt(req.notes.as_deref())),
                actor_id: ctx.actor.id.clone(),
                occurred_at: now,
            },
        )?;

        Ok(json!({
            "quote_id": saved.id,
            "lifecycle_status": "expired",
            "expired_at": now,
            "quote": saved,
        }))
    }
}

fn save_transition(
    db: &TenantDb,
    company: &CompanyCode,
    actor_id: &str,
    updated: &QuoteEstimateRecord,
    version: u64,
    payload: QuoteLifecycleEventPayload,
) -> ErpResult<QuoteEstimateRecord> {
    let event = lifecycle_event(company, actor_id, payload)?;
    db.with_writer_tx(|tx| {
        let saved = MasterStore::update(tx, updated, version)?.data;
        TenantDb::append_events_in_tx(tx, &[event])?;
        Ok(saved)
    })
}

fn lifecycle_event(
    company: &CompanyCode,
    actor_id: &str,
    payload: QuoteLifecycleEventPayload,
) -> ErpResult<EventEnvelope> {
    Ok(EventEnvelope::new(
        company.clone(),
        None,
        actor_id,
        CRM_WRITER_ID,
        AGG_QUOTE_LIFECYCLE,
        &payload.quote_id,
        EV_QUOTE_LIFECYCLE_CHANGED,
        serde_json::to_value(&payload)?,
    ))
}

fn list_company_quotes(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<Vec<StoredEntity<QuoteEstimateRecord>>> {
    db.with_reader(|conn| {
        let page = MasterStore::list::<QuoteEstimateRecord>(
            conn,
            &ListQuery {
                company: Some(company.as_str().to_string()),
                include_archived: true,
                limit: Some(500),
                ..Default::default()
            },
        )?;
        Ok(page.items)
    })
}

fn split_quote_revision(id: &str) -> (String, u32) {
    let trimmed = id.trim();
    if let Some(pos) = trimmed.rfind("-R") {
        let base = &trimmed[..pos];
        let rev_part = &trimmed[pos + 2..];
        if !base.is_empty()
            && !rev_part.is_empty()
            && rev_part.chars().all(|c| c.is_ascii_digit())
            && let Ok(n) = rev_part.parse::<u32>()
            && n >= 1
        {
            return (base.to_string(), n);
        }
    }
    (trimmed.to_string(), 1)
}

fn fallback_lifecycle_status(status: QuoteStatus) -> &'static str {
    match status {
        QuoteStatus::Draft => "draft",
        QuoteStatus::Sent => "sent",
        QuoteStatus::Approved => "accepted",
        QuoteStatus::Converted => "converted",
        QuoteStatus::Declined => "expired",
    }
}

fn quote_subtotal(q: &QuoteEstimateRecord) -> Option<Decimal> {
    match q.mode {
        QuoteMode::MutuallyExclusiveQtyBreaks if !q.qty_options.is_empty() => q
            .qty_options
            .iter()
            .find(|o| o.selected)
            .map(|o| round_2dp(o.total_price)),
        _ => Some(round_2dp(q.lines.iter().map(|l| l.line_total).sum())),
    }
}

fn load_quote_lifecycle_map(
    db: &TenantDb,
    company: &CompanyCode,
) -> ErpResult<BTreeMap<String, QuoteLifecycleMeta>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_QUOTE_LIFECYCLE.to_string()),
        ..Default::default()
    })?;
    let mut map: BTreeMap<String, QuoteLifecycleMeta> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_QUOTE_REVISED => {
                if let Ok(p) = serde_json::from_value::<QuoteRevisedEventPayload>(ev.payload) {
                    let prev = map.entry(p.previous_quote_id.clone()).or_default();
                    prev.lifecycle_status = Some("superseded".to_string());
                    prev.superseded_by_quote_id = Some(p.new_quote_id.clone());
                    prev.superseded_at = Some(p.revised_at);
                    if prev.base_quote_id.is_none() {
                        prev.base_quote_id = Some(p.base_quote_id.clone());
                    }

                    let next = map.entry(p.new_quote_id).or_default();
                    next.lifecycle_status = Some("draft".to_string());
                    next.revision_number = Some(p.revision_number);
                    next.base_quote_id = Some(p.base_quote_id);
                    next.parent_quote_id = Some(p.previous_quote_id);
                }
            }
            EV_QUOTE_LIFECYCLE_CHANGED => {
                if let Ok(p) = serde_json::from_value::<QuoteLifecycleEventPayload>(ev.payload) {
                    let entry = map.entry(p.quote_id).or_default();
                    entry.lifecycle_status = Some(p.to_status.clone());
                    match p.to_status.as_str() {
                        "sent" => {
                            entry.sent_at = Some(p.occurred_at);
                            if p.recipient_email.is_some() {
                                entry.recipient_email = p.recipient_email;
                            }
                        }
                        "accepted" => {
                            entry.accepted_at = Some(p.occurred_at);
                        }
                        "expired" => {
                            entry.expired_at = Some(p.occurred_at);
                        }
                        "superseded" => {
                            entry.superseded_at = Some(p.occurred_at);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(map)
}

/// When a customer's acceptance happened: now when it was today, else noon of that local day.
fn accepted_at(day: NaiveDate, today: NaiveDate, utc_offset_minutes: Option<i16>) -> DateTime<Utc> {
    if day == today {
        return Utc::now();
    }
    let noon = day.and_hms_opt(12, 0, 0).expect("noon exists").and_utc();
    noon - chrono::Duration::minutes(i64::from(utc_offset_minutes.unwrap_or(0)))
}

fn effective_quote_lifecycle_status<'a>(
    q: &QuoteEstimateRecord,
    meta: Option<&'a QuoteLifecycleMeta>,
    today: chrono::NaiveDate,
) -> &'a str {
    if q.status == QuoteStatus::Converted || q.converted_so_id.is_some() {
        return "converted";
    }
    let base = meta
        .and_then(|m| m.lifecycle_status.as_deref())
        .unwrap_or_else(|| fallback_lifecycle_status(q.status));
    if matches!(base, "converted" | "superseded" | "declined") {
        return base;
    }
    if q.valid_until.is_some_and(|d| d < today) {
        return "expired";
    }
    base
}

fn load_quote_stored(
    db: &TenantDb,
    actor: &Actor,
    requested_company: Option<&str>,
    quote_id: &str,
) -> ErpResult<StoredEntity<QuoteEstimateRecord>> {
    let trimmed = quote_id.trim();
    let stored = db
        .with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, trimmed))?
        .ok_or_else(|| ErpError::NotFound(format!("quote '{trimmed}' was not found")))?;

    if let Some(req_co) = trim_opt(requested_company)
        && stored.data.company.as_str() != req_co
    {
        return Err(ErpError::NotFound(format!(
            "quote '{trimmed}' was not found in company '{req_co}'"
        )));
    }
    ensure_scope(actor, &stored.data.company, None, "read_quote")?;
    Ok(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn append_quote_lifecycle_event(
        db: &TenantDb,
        company: &CompanyCode,
        actor: &str,
        payload: QuoteLifecycleEventPayload,
    ) -> ErpResult<()> {
        db.append(&[lifecycle_event(company, actor, payload)?])?;
        Ok(())
    }

    fn seed_quote(
        db: &TenantDb,
        quote_id: &str,
        status: QuoteStatus,
        converted_so_id: Option<&str>,
    ) {
        let future_valid = business_date(Utc::now(), None) + chrono::Duration::days(30);
        let quote: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": quote_id,
            "company": "US01",
            "customer_id": "CUST-01",
            "quote_date": business_date(Utc::now(), None),
            "valid_until": future_valid,
            "title": format!("Quote {quote_id}"),
            "status": status,
            "converted_so_id": converted_so_id,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-01",
                "description": "Machined Housing",
                "qty": "5",
                "unit": Unit::Ea,
                "unit_price": "150.00",
                "line_total": "750.00"
            }]
        }))
        .expect("quote record");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &quote)?;
            Ok(())
        })
        .expect("seed quote");
    }

    fn sales_view(db: &TenantDb, actor: &Actor, id: &str) -> Value {
        use bomcad_sales::orders_service::{
            SalesOrdersCaller,
            quotes::{ListSalesQuotesQuery, list_quotes},
        };
        let result = list_quotes(
            db,
            SalesOrdersCaller {
                actor,
                is_agent: false,
            },
            ListSalesQuotesQuery {
                company: Some("US01".into()),
                ..Default::default()
            },
        )
        .unwrap();
        result.data["quotes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["id"] == id)
            .unwrap()
            .clone()
    }

    #[test]
    fn an_acceptance_keeps_the_day_the_customer_said_yes() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("sales");
        let ctx = CrmContext {
            actor: &actor,
            members: &[],
        };
        let today = business_date(Utc::now(), Some(0));
        let tuesday = today - chrono::Duration::days(2);
        for id in ["QT-TUE", "QT-AHEAD", "QT-EARLY"] {
            seed_quote(&db, id, QuoteStatus::Sent, None);
        }
        db.with_writer_tx(|tx| {
            for (id, dated, valid) in [("QT-TUE", tuesday - chrono::Duration::days(1), tuesday),
                ("QT-EARLY", today, today + chrono::Duration::days(30))] {
                let prior = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
                let mut quote = prior.data;
                quote.quote_date = dated;
                quote.valid_until = Some(valid);
                MasterStore::update(tx, &quote, prior.version)?;
            }
            Ok(())
        })
        .unwrap();
        let accept = |id: &str, day| CrmEngine::accept_quote(&db, &ctx, id, QuoteActionRequest {
            accepted_on: Some(day),
            utc_offset_minutes: Some(0),
            ..Default::default()
        });

        let accepted = accept("QT-TUE", tuesday).unwrap();
        let at: DateTime<Utc> = serde_json::from_value(accepted["accepted_at"].clone()).unwrap();
        assert_eq!(at.date_naive(), tuesday);
        let saved = db.with_reader(|c| MasterStore::get::<QuoteEstimateRecord>(c, "QT-TUE")).unwrap().unwrap();
        assert_eq!(saved.data.approved_at.map(|at| at.date_naive()), Some(tuesday));
        assert!(accept("QT-AHEAD", today + chrono::Duration::days(1)).is_err());
        assert!(accept("QT-EARLY", today - chrono::Duration::days(1)).is_err());
        assert!(accept("QT-EARLY", today).is_ok());
    }

    #[test]
    fn a_reply_can_be_recorded_through_the_last_day_at_the_selling_desk() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("sales");
        let ctx = CrmContext {
            actor: &actor,
            members: &[],
        };
        let id = "QT-TODAY";
        seed_quote(&db, id, QuoteStatus::Sent, None);
        let west = Some(-720);
        let east = Some(840);
        let date = business_date(Utc::now(), west);
        db.with_writer_tx(|tx| {
            let prior = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
            let mut quote = prior.data;
            quote.quote_date = date;
            quote.valid_until = Some(date);
            MasterStore::update(tx, &quote, prior.version)?;
            Ok(())
        })
        .unwrap();
        let answer = |utc_offset_minutes| {
            CrmEngine::accept_quote(
                &db,
                &ctx,
                id,
                QuoteActionRequest {
                    utc_offset_minutes,
                    ..Default::default()
                },
            )
        };
        assert!(answer(east).is_err());
        assert!(answer(west).is_ok());
    }

    #[test]
    fn a_reply_identifies_the_offer_even_after_sending_and_excludes_changed_prices() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("sales");
        let ctx = CrmContext {
            actor: &actor,
            members: &[],
        };
        let id = "QT-BUYER";
        seed_quote(&db, id, QuoteStatus::Draft, None);
        let before = sales_view(&db, &actor, id);
        let action = || QuoteActionRequest {
            offer_key: Some(before["offer_key"].as_str().unwrap().into()),
            ..Default::default()
        };
        CrmEngine::send_quote(&db, &ctx, id, action()).unwrap();
        assert_eq!(
            sales_view(&db, &actor, id)["offer_key"],
            before["offer_key"]
        );
        db.with_writer_tx(|tx| {
            let prior = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
            let mut changed = prior.data;
            changed.lines[0].unit_price += Decimal::ONE;
            changed.lines[0].line_total += Decimal::from(5);
            MasterStore::update(tx, &changed, prior.version)?;
            Ok(())
        })
        .unwrap();
        assert_ne!(
            sales_view(&db, &actor, id)["offer_key"],
            before["offer_key"]
        );
        assert!(CrmEngine::accept_quote(&db, &ctx, id, action()).is_err());
        assert_eq!(sales_view(&db, &actor, id)["status"], "sent");
    }

    #[test]
    fn accepting_locks_the_offered_terms_even_when_customer_defaults_change() {
        use bomcad_master::CustomerRecord;
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("sales");
        let ctx = CrmContext {
            actor: &actor,
            members: &[],
        };
        let id = "QT-CREDIT";
        seed_quote(&db, id, QuoteStatus::Draft, None);
        db.with_writer_tx(|tx| {
            let account: CustomerRecord = serde_json::from_value(json!({
                "id":"CUST-01","company":"US01","code":"HPR","name":"High Plains","payment_terms_days":0
            }))?;
            MasterStore::create(tx,&account)?;
            Ok(())
        }).unwrap();
        let change = |days| {
            db.with_writer_tx(|tx| {
                let stored = MasterStore::get::<CustomerRecord>(tx, "CUST-01")?.unwrap();
                let mut account = stored.data;
                account.payment_terms_days = days;
                MasterStore::update(tx, &account, stored.version)?;
                Ok(())
            })
            .unwrap();
        };
        let before = sales_view(&db, &actor, id);
        let action = || QuoteActionRequest {
            offer_key: Some(before["offer_key"].as_str().unwrap().into()),
            ..Default::default()
        };
        CrmEngine::send_quote(&db, &ctx, id, action()).unwrap();
        change(30);
        assert!(CrmEngine::accept_quote(&db, &ctx, id, action()).is_err());
        change(0);
        CrmEngine::accept_quote(&db, &ctx, id, action()).unwrap();
        change(60);
        let accepted = sales_view(&db, &actor, id);
        assert_eq!(accepted["payment_terms_days"], 0);
        assert_eq!(accepted["offer_buyer"], "High Plains");
        assert_eq!(accepted["offer_key"], before["offer_key"]);
    }

    #[test]
    fn a_counteroffer_becomes_a_distinct_draft_with_no_po_or_stale_acceptance() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("sales");
        let ctx = CrmContext {
            actor: &actor,
            members: &[],
        };
        let id = "QT-PROPOSAL";
        seed_quote(&db, id, QuoteStatus::Sent, None);
        let before = sales_view(&db, &actor, id);
        let proposal = || {
            let mut line: QuoteLineRecord =
                serde_json::from_value(before["lines"][0].clone()).unwrap();
            line.qty = Decimal::from(10);
            line.unit_price = Decimal::from(129);
            line.line_total = Decimal::from(1290);
            ReviseQuoteRequest {
                offer_key: Some(before["offer_key"].as_str().unwrap().into()),
                customer_request: Some("June asks for ten at 125".into()),
                proposed_lines: Some(vec![line]),
                ..Default::default()
            }
        };
        let mut wrong = proposal();
        wrong.offer_key = Some("another offer".into());
        assert!(CrmEngine::revise_quote(&db, &ctx, id, wrong).is_err());
        let mut wrong = proposal();
        wrong.proposed_lines.as_mut().unwrap()[0].qty = Decimal::from(11);
        assert!(CrmEngine::revise_quote(&db, &ctx, id, wrong).is_err());
        let result = CrmEngine::revise_quote(&db, &ctx, id, proposal()).unwrap();
        assert!(CrmEngine::revise_quote(&db, &ctx, id, proposal()).is_err());
        assert!(CrmEngine::accept_quote(&db, &ctx, id, QuoteActionRequest::default()).is_err());
        let next = result["quote"]["id"].as_str().unwrap();
        assert_eq!(next, "QT-PROPOSAL-R2");
        let first = sales_view(&db, &actor, id);
        assert_eq!(first["lifecycle_status"], "superseded");
        assert_eq!(first["superseded_by_quote_id"], next);
        assert_eq!(first["lines"], before["lines"]);
        let current = sales_view(&db, &actor, next);
        assert_eq!(current["previous_quote_id"], id);
        assert_eq!(current["customer_request"], "June asks for ten at 125");
        assert_eq!(current["status"], "draft");
        assert!(current["customer_po"].is_null() && current["notes"].is_null());
        assert_eq!(current["lines"][0]["qty"], "10");
        assert_ne!(current["offer_key"], before["offer_key"]);
        CrmEngine::send_quote(&db, &ctx, next, QuoteActionRequest::default()).unwrap();
        let accept = |offer: &Value| QuoteActionRequest {
            offer_key: Some(offer["offer_key"].as_str().unwrap().into()),
            customer_po: Some("PO-105".into()),
            notes: Some("June Moreno".into()),
            ..Default::default()
        };
        assert!(CrmEngine::accept_quote(&db, &ctx, next, accept(&before)).is_err());
        CrmEngine::accept_quote(&db, &ctx, next, accept(&current)).unwrap();
        let awarded = sales_view(&db, &actor, next);
        assert_eq!(awarded["customer_po"], "PO-105");
        assert_eq!(awarded["buyer_note"], "June Moreno");
    }

    #[test]
    fn customer_must_choose_one_offered_batch_and_cannot_switch_after_acceptance() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("sales");
        let ctx = CrmContext {
            actor: &actor,
            members: &[],
        };
        let id = "QT-OPTIONS";
        seed_quote(&db, id, QuoteStatus::Sent, None);
        db.with_writer_tx(|tx| {
            let stored = MasterStore::get::<QuoteEstimateRecord>(tx, id)?.unwrap();
            let mut quote = stored.data;
            let mut batch = quote.lines.remove(0);
            quote.mode = QuoteMode::MutuallyExclusiveQtyBreaks;
            for qty in [12, 20, 50] {
                batch.qty = Decimal::from(qty);
                batch.line_total = batch.unit_price * batch.qty;
                quote.qty_options.push(serde_json::from_value(json!({
                    "option_id":qty.to_string(),"label":"Machined housing","qty":qty.to_string(),
                    "unit_price":"150.00","total_price":batch.line_total.to_string(),"batch":batch
                }))?);
            }
            MasterStore::update(tx, &quote, stored.version)?;
            Ok(())
        })
        .unwrap();
        let accept = |qty: Option<i32>| {
            CrmEngine::accept_quote(
                &db,
                &ctx,
                id,
                QuoteActionRequest {
                    selected_qty: qty.map(Decimal::from),
                    ..Default::default()
                },
            )
        };
        let history = CrmEngine::get_quote_revisions(&db, &ctx, id, None, None).unwrap();
        assert!(history["revisions"][0]["grand_total"].is_null());
        assert_eq!(history["revisions"][0]["option_count"], 3);
        assert!(accept(None).is_err());
        assert!(accept(Some(19)).is_err());
        let accepted = accept(Some(20)).unwrap();
        let saved: QuoteEstimateRecord = serde_json::from_value(accepted["quote"].clone()).unwrap();
        assert_eq!(saved.lines.len(), 1);
        assert_eq!(saved.lines[0].qty, Decimal::from(20));
        assert_eq!(quote_subtotal(&saved), Some(Decimal::from(3000)));
        assert_eq!(saved.qty_options.iter().filter(|o| o.selected).count(), 1);
        assert!(accept(Some(12)).is_err());
    }

    #[test]
    fn converted_quotes_report_converted_and_reject_all_lifecycle_transitions() {
        assert_eq!(
            fallback_lifecycle_status(QuoteStatus::Converted),
            "converted"
        );

        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-1");
        let ctx = CrmContext {
            actor: &admin,
            members: &[],
        };
        let company = CompanyCode::new("US01");

        seed_quote(
            &db,
            "QT-CONV-BOTH",
            QuoteStatus::Converted,
            Some("SO-2026-0001"),
        );
        seed_quote(
            &db,
            "QT-CONV-SO-ONLY",
            QuoteStatus::Sent,
            Some("SO-2026-0002"),
        );
        seed_quote(&db, "QT-CONV-STATUS-ONLY", QuoteStatus::Converted, None);

        // Append stale sent lifecycle events to confirm persisted conversion takes precedence.
        for qid in ["QT-CONV-BOTH", "QT-CONV-SO-ONLY", "QT-CONV-STATUS-ONLY"] {
            append_quote_lifecycle_event(
                &db,
                &company,
                &admin.id,
                QuoteLifecycleEventPayload {
                    quote_id: qid.to_string(),
                    from_status: "draft".to_string(),
                    to_status: "sent".to_string(),
                    customer_po: None,
                    accepted_terms: None,
                    recipient_email: Some("buyer@acme.test".to_string()),
                    notes: None,
                    actor_id: admin.id.clone(),
                    occurred_at: Utc::now(),
                },
            )
            .expect("append lifecycle event");
        }

        for qid in ["QT-CONV-BOTH", "QT-CONV-SO-ONLY", "QT-CONV-STATUS-ONLY"] {
            let chain = CrmEngine::get_quote_revisions(&db, &ctx, qid, Some("US01"), None)
                .expect("load quote revisions");
            assert_eq!(
                chain["revisions"][0]["lifecycle_status"], "converted",
                "expected converted lifecycle_status for {qid}"
            );

            let rev_err = CrmEngine::revise_quote(&db, &ctx, qid, ReviseQuoteRequest::default())
                .expect_err("converted quote rejects revise");
            assert!(
                matches!(rev_err, ErpError::Validation(ref m) if m.contains("converted")),
                "unexpected revise error for {qid}: {rev_err:?}"
            );

            let send_err = CrmEngine::send_quote(&db, &ctx, qid, QuoteActionRequest::default())
                .expect_err("converted quote rejects send");
            assert!(
                matches!(send_err, ErpError::Validation(ref m) if m.contains("converted")),
                "unexpected send error for {qid}: {send_err:?}"
            );

            let accept_err = CrmEngine::accept_quote(&db, &ctx, qid, QuoteActionRequest::default())
                .expect_err("converted quote rejects accept");
            assert!(
                matches!(accept_err, ErpError::Validation(ref m) if m.contains("converted")),
                "unexpected accept error for {qid}: {accept_err:?}"
            );

            let expire_err = CrmEngine::expire_quote(&db, &ctx, qid, QuoteActionRequest::default())
                .expect_err("converted quote rejects expire");
            assert!(
                matches!(expire_err, ErpError::Validation(ref m) if m.contains("converted")),
                "unexpected expire error for {qid}: {expire_err:?}"
            );
        }
    }

    #[test]
    fn accepted_then_expired_quote_reports_expired_and_revises_with_fresh_default_validity() {
        let db = TenantDb::open_in_memory().expect("in-memory tenant db");
        let admin = Actor::system_admin("admin-1");
        let ctx = CrmContext {
            actor: &admin,
            members: &[],
        };
        let company = CompanyCode::new("US01");
        let today = business_date(Utc::now(), None);
        let expired_date = today - chrono::Duration::days(5);
        let expected_fresh_valid = (today + chrono::Duration::days(30)).to_string();

        let expired_accepted: QuoteEstimateRecord = serde_json::from_value(json!({
            "id": "QT-ACC-EXP",
            "company": "US01",
            "customer_id": "CUST-01",
            "quote_date": today - chrono::Duration::days(35),
            "valid_until": expired_date,
            "title": "Expired Accepted Quote",
            "status": QuoteStatus::Approved,
            "lines": [{
                "line_no": 1,
                "item_id": "PART-01",
                "description": "Machined Housing",
                "qty": "5",
                "unit": Unit::Ea,
                "unit_price": "150.00",
                "line_total": "750.00"
            }]
        }))
        .expect("expired accepted quote");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &expired_accepted)?;
            Ok(())
        })
        .expect("seed expired accepted quote");

        append_quote_lifecycle_event(
            &db,
            &company,
            &admin.id,
            QuoteLifecycleEventPayload {
                quote_id: "QT-ACC-EXP".to_string(),
                from_status: "sent".to_string(),
                to_status: "accepted".to_string(),
                customer_po: None,
                accepted_terms: None,
                recipient_email: None,
                notes: None,
                actor_id: admin.id.clone(),
                occurred_at: Utc::now(),
            },
        )
        .expect("append accepted lifecycle event");

        let chain_before =
            CrmEngine::get_quote_revisions(&db, &ctx, "QT-ACC-EXP", Some("US01"), None)
                .expect("load revisions before revise");
        assert_eq!(chain_before["revisions"][0]["lifecycle_status"], "expired");

        let revised = CrmEngine::revise_quote(
            &db,
            &ctx,
            "QT-ACC-EXP",
            ReviseQuoteRequest {
                company: Some("US01".to_string()),
                reason: Some("Refresh expired accepted quote".to_string()),
                ..Default::default()
            },
        )
        .expect("expired accepted quote can be revised");
        assert_eq!(revised["quote"]["id"], "QT-ACC-EXP-R2");
        assert_eq!(revised["lifecycle_status"], "draft");
        assert_eq!(revised["quote"]["valid_until"], expected_fresh_valid);

        // Superseded revision stays superseded even when its valid_until is in the past.
        let chain_after =
            CrmEngine::get_quote_revisions(&db, &ctx, "QT-ACC-EXP-R2", Some("US01"), None)
                .expect("load revisions after revise");
        assert_eq!(
            chain_after["revisions"][0]["lifecycle_status"],
            "superseded"
        );
        assert_eq!(chain_after["revisions"][1]["lifecycle_status"], "draft");
        let sup_err =
            CrmEngine::revise_quote(&db, &ctx, "QT-ACC-EXP", ReviseQuoteRequest::default())
                .expect_err("superseded revision rejects revise");
        assert!(
            matches!(sup_err, ErpError::Validation(ref m) if m.contains("superseded")),
            "unexpected superseded error: {sup_err:?}"
        );

        // Active accepted quote with future valid_until remains accepted and cannot be revised.
        seed_quote(&db, "QT-ACC-LIVE", QuoteStatus::Approved, None);
        let live_err =
            CrmEngine::revise_quote(&db, &ctx, "QT-ACC-LIVE", ReviseQuoteRequest::default())
                .expect_err("non-expired accepted quote rejects revise");
        assert!(
            matches!(live_err, ErpError::Validation(ref m) if m.contains("accepted")),
            "unexpected live accepted error: {live_err:?}"
        );
    }
}
