//! A quote after it is written: sent, accepted, expired or revised. A revision keeps the quote's
//! number and records the copy it replaces, so the history of one offer is one record.
use super::*;
use bomcad_master::StoredEntity;

pub(crate) const QUOTE_AGG: &str = "quote";
pub(crate) const EV_REVISED: &str = "quote.revised";
pub(crate) const EV_SENT: &str = "quote.sent";
pub(crate) const EV_ACCEPTED: &str = "quote.accepted";
pub(crate) const EV_EXPIRED: &str = "quote.expired";
pub(crate) const EV_CONVERTED: &str = "quote.converted";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Revised {
    quote_id: String,
    revision: u32,
    /// The quote as it stood before this revision.
    previous: QuoteEstimateRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_request: Option<String>,
    revised_by: String,
    revised_at: DateTime<Utc>,
}

/// One step of a quote's lifecycle, written as `quote.sent`, `quote.accepted`, `quote.expired`
/// or `quote.converted`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Transition {
    pub quote_id: String,
    pub from_status: String,
    pub to_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_terms: Option<reply::AcceptedTerms>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<String>,
    pub actor_id: String,
    pub occurred_at: DateTime<Utc>,
}

impl Transition {
    pub(crate) fn new(quote_id: &str, from: &str, to: &str, actor_id: &str, at: DateTime<Utc>) -> Self {
        Self {
            quote_id: quote_id.to_owned(),
            from_status: from.to_owned(),
            to_status: to.to_owned(),
            recipient_email: None,
            customer_po: None,
            accepted_terms: None,
            notes: None,
            sales_order_id: None,
            invoice_id: None,
            actor_id: actor_id.to_owned(),
            occurred_at: at,
        }
    }

    pub(crate) fn event(&self, company: &CompanyCode) -> ErpResult<EventEnvelope> {
        let kind = match self.to_status.as_str() {
            "sent" => EV_SENT,
            "accepted" => EV_ACCEPTED,
            "expired" => EV_EXPIRED,
            "converted" => EV_CONVERTED,
            other => {
                return Err(ErpError::Validation(format!("A quote cannot become '{other}'.")));
            }
        };
        Ok(EventEnvelope::new(
            company.clone(),
            None,
            &self.actor_id,
            "sales",
            QUOTE_AGG,
            &self.quote_id,
            kind,
            serde_json::to_value(self)?,
        ))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct QuoteLineOverrideInput {
    #[serde(default)]
    pub item_id: Option<String>,
    pub description: String,
    pub qty: FlexDec,
    #[serde(default)]
    pub unit: Option<String>,
    pub unit_price: FlexDec,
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
    #[serde(default)]
    pub tax_amount: Option<FlexDec>,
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
    #[serde(default)]
    pub selected_qty: Option<FlexDec>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    /// The day the customer accepted, when it was before today.
    #[serde(default)]
    pub accepted_on: Option<NaiveDate>,
}

#[derive(Debug, Default, Deserialize)]
pub struct QuoteRevisionsQuery {
    pub utc_offset_minutes: Option<i16>,
    #[serde(default)]
    pub company: Option<String>,
}

fn trimmed(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

/// The quote in the caller's company, with the version a change must replace.
pub(crate) fn load(
    db: &TenantDb,
    company: &CompanyCode,
    quote_id: &str,
) -> SalesOrdersResult<StoredEntity<QuoteEstimateRecord>> {
    let id = quote_id.trim();
    db.with_reader(|conn| MasterStore::get::<QuoteEstimateRecord>(conn, id))?
        .filter(|stored| &stored.data.company == company)
        .ok_or_else(|| SalesOrdersError::NotFound(format!("quote '{id}' not found")))
}

fn current_status(db: &TenantDb, quote: &QuoteEstimateRecord, today: NaiveDate) -> SalesOrdersResult<String> {
    let statuses = history::read(db, &quote.company)?;
    Ok(resolve_quote_lifecycle_status(
        quote,
        statuses.get(&quote.id).map(|h| h.status.as_str()),
        today,
    ))
}

fn save_transition(
    db: &TenantDb,
    company: &CompanyCode,
    updated: &QuoteEstimateRecord,
    version: u64,
    transition: &Transition,
) -> SalesOrdersResult<QuoteEstimateRecord> {
    let event = transition.event(company)?;
    Ok(db.with_writer_tx(|tx| {
        let saved = MasterStore::update(tx, updated, version)?.data;
        TenantDb::append_events_in_tx(tx, &[event])?;
        Ok(saved)
    })?)
}

/// Records a new revision under the same number, keeping the copy it replaces in `quote.revised`.
pub(crate) fn save_revision(
    db: &TenantDb,
    actor: &Actor,
    stored: &StoredEntity<QuoteEstimateRecord>,
    next: QuoteEstimateRecord,
    reason: Option<String>,
    customer_request: Option<String>,
) -> SalesOrdersResult<QuoteEstimateRecord> {
    save_revision_checked(db, actor, stored, next, reason, customer_request, false)
}

fn save_revision_checked(
    db: &TenantDb,
    actor: &Actor,
    stored: &StoredEntity<QuoteEstimateRecord>,
    mut next: QuoteEstimateRecord,
    reason: Option<String>,
    customer_request: Option<String>,
    verify_correction: bool,
) -> SalesOrdersResult<QuoteEstimateRecord> {
    if next.customer_document.as_ref().and_then(CustomerDocument::revision_count).is_none() {
        next.revision = stored.data.revision + 1;
    }
    if next.revision <= stored.data.revision {
        return Err(SalesOrdersError::Conflict(format!(
            "Quote {} already has revision {}. Reopen it to see the latest copy.",
            next.id, stored.data.revision
        )));
    }
    let revised = Revised {
        quote_id: next.id.clone(),
        revision: next.revision,
        previous: stored.data.clone(),
        reason,
        customer_request,
        revised_by: actor.id.clone(),
        revised_at: Utc::now(),
    };
    let event = EventEnvelope::new(
        next.company.clone(),
        None,
        &actor.id,
        "sales",
        QUOTE_AGG,
        &next.id,
        EV_REVISED,
        serde_json::to_value(&revised)
            .map_err(|e| SalesOrdersError::Internal(format!("serializing revision: {e}")))?,
    );
    Ok(db.with_writer_tx(|tx| {
        if verify_correction {
            let prior_study = alternatives::display_line(&stored.data)
                .and_then(|l| l.configuration_json.as_ref())
                .and_then(|v| v.get("study"))
                .ok_or_else(|| {
                    ErpError::Validation(
                        "accepted quotes are finalized and cannot be revised".into(),
                    )
                })?;
            let new_study = next
                .lines
                .first()
                .and_then(|l| l.configuration_json.as_ref())
                .and_then(|v| v.get("study"))
                .ok_or_else(|| {
                    ErpError::Validation(
                        "Check the corrected engineering revision, quantity and price before saving."
                            .into(),
                    )
                })?;
            if bomcad_issues::require_study_approval(tx, &next.company, prior_study).is_ok() {
                return Err(ErpError::Validation(
                    "accepted quotes are finalized and cannot be revised".into(),
                ));
            }
            bomcad_issues::require_study_approval(tx, &next.company, new_study)?;
        }
        let saved = MasterStore::update(tx, &next, stored.version)?.data;
        TenantDb::append_events_in_tx(tx, &[event])?;
        Ok(saved)
    })?)
}

fn accept_quantity(quote: &mut QuoteEstimateRecord, quantity: Option<Decimal>) -> SalesOrdersResult<()> {
    let builds = quote.qty_options.iter().any(|option| option.batch.is_some());
    if !builds && quantity.is_none() {
        return Ok(());
    }
    let matches = quote
        .qty_options
        .iter()
        .filter(|o| Some(o.qty) == quantity)
        .count();
    if matches != 1 || quantity.is_none_or(|q| q <= Decimal::ZERO) {
        return Err(SalesOrdersError::Validation(
            "Choose the quantity the customer accepted from this quote.".into(),
        ));
    }
    if builds && (!quote.lines.is_empty() || quote.qty_options.iter().any(|o| o.batch.is_none())) {
        return Err(SalesOrdersError::Validation(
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
                return Err(SalesOrdersError::Validation(
                    "The quoted price and build no longer agree.".into(),
                ));
            }
            quote.lines.push(batch.clone());
        }
    }
    Ok(())
}

/// When a customer's acceptance happened: now when it was today, else noon of that local day.
fn accepted_at(day: NaiveDate, today: NaiveDate, utc_offset_minutes: Option<i16>) -> DateTime<Utc> {
    if day == today {
        return Utc::now();
    }
    let noon = day.and_hms_opt(12, 0, 0).expect("noon exists").and_utc();
    noon - chrono::Duration::minutes(i64::from(utc_offset_minutes.unwrap_or(0)))
}

pub fn send_quote(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    req: QuoteActionRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(caller.as_ledger_caller(), &company, None, PERMS_WRITE_OR_CANCEL_SALES)?;
    let stored = load(db, &company, quote_id)?;
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let current = current_status(db, &stored.data, today)?;
    if current != "draft" {
        return Err(SalesOrdersError::Validation(format!(
            "only draft quotes can be sent (quote '{}' is currently '{current}')",
            stored.data.id
        )));
    }
    if let Some(expected) = req.offer_key.as_deref() {
        reply::check_offer(db, &stored.data, expected)?;
    }
    let mut updated = stored.data.clone();
    updated.status = QuoteStatus::Sent;
    let now = Utc::now();
    let mut transition = Transition::new(&updated.id, &current, "sent", &caller.actor.id, now);
    transition.recipient_email = trimmed(req.recipient_email.as_deref());
    transition.notes = trimmed(req.notes.as_deref());
    let saved = save_transition(db, &company, &updated, stored.version, &transition)?;
    Ok(SalesOrdersOutcome::ok(json!({
        "quote_id": saved.id,
        "lifecycle_status": "sent",
        "sent_at": now,
        "recipient_email": transition.recipient_email,
        "quote": saved,
    })))
}

pub fn accept_quote(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    req: QuoteActionRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(caller.as_ledger_caller(), &company, None, PERMS_WRITE_OR_CANCEL_SALES)?;
    let stored = load(db, &company, quote_id)?;
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let accepted_on = req.accepted_on.unwrap_or(today);
    if accepted_on > today {
        return Err(SalesOrdersError::Validation(
            "Choose the day the customer accepted: today or earlier.".into(),
        ));
    }
    if accepted_on < stored.data.quote_date {
        return Err(SalesOrdersError::Validation(format!(
            "Quote '{}' is dated {}. Choose that day or later for the acceptance.",
            stored.data.id, stored.data.quote_date
        )));
    }
    let current = current_status(db, &stored.data, accepted_on)?;
    if current != "sent" {
        return Err(SalesOrdersError::Validation(format!(
            "only sent quotes can be accepted (quote '{}' is currently '{current}')",
            stored.data.id
        )));
    }
    if let Some(valid_until) = stored.data.valid_until
        && valid_until < accepted_on
    {
        return Err(SalesOrdersError::Validation(format!(
            "quote '{}' expired on {valid_until} and cannot be accepted; revise it instead",
            stored.data.id
        )));
    }
    let selected_qty = req.selected_qty.map(|q| q.parse("selected_qty")).transpose()?;
    let now = accepted_at(accepted_on, today, req.utc_offset_minutes);
    let terms = reply::accepted_terms(db, &stored.data, req.offer_key.as_deref())?;
    let mut updated = stored.data.clone();
    accept_quantity(&mut updated, selected_qty)?;
    updated.status = QuoteStatus::Approved;
    updated.approved_at = Some(now);
    let mut transition = Transition::new(&updated.id, &current, "accepted", &caller.actor.id, now);
    transition.customer_po = trimmed(req.customer_po.as_deref());
    transition.accepted_terms = Some(terms);
    transition.notes = trimmed(req.notes.as_deref());
    let saved = save_transition(db, &company, &updated, stored.version, &transition)?;
    Ok(SalesOrdersOutcome::ok(json!({
        "quote_id": saved.id,
        "lifecycle_status": "accepted",
        "accepted_at": now,
        "quote": saved,
    })))
}

pub fn expire_quote(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    req: QuoteActionRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(caller.as_ledger_caller(), &company, None, PERMS_WRITE_OR_CANCEL_SALES)?;
    let stored = load(db, &company, quote_id)?;
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let current = current_status(db, &stored.data, today)?;
    if !matches!(current.as_str(), "draft" | "sent") {
        return Err(SalesOrdersError::Validation(format!(
            "only draft or sent quotes can be expired (quote '{}' is currently '{current}')",
            stored.data.id
        )));
    }
    if let Some(expected) = req.offer_key.as_deref() {
        reply::check_offer(db, &stored.data, expected)?;
    }
    let mut updated = stored.data.clone();
    updated.status = QuoteStatus::Declined;
    let now = Utc::now();
    let mut transition = Transition::new(&updated.id, &current, "expired", &caller.actor.id, now);
    transition.notes = trimmed(req.reason.as_deref()).or_else(|| trimmed(req.notes.as_deref()));
    let saved = save_transition(db, &company, &updated, stored.version, &transition)?;
    Ok(SalesOrdersOutcome::ok(json!({
        "quote_id": saved.id,
        "lifecycle_status": "expired",
        "expired_at": now,
        "quote": saved,
    })))
}

/// Revises a quote under the same number: new lines, terms or the customer's requested change,
/// back to a draft that must be sent again.
pub fn revise_quote(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    req: ReviseQuoteRequest,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let company = resolve_company_code(db, caller.actor, req.company.as_deref())?;
    enforce_write_any(caller.as_ledger_caller(), &company, None, PERMS_CREATE_QUOTE)?;
    let stored = load(db, &company, quote_id)?;
    let source = &stored.data;
    let today = business_date(Utc::now(), req.utc_offset_minutes);
    let current = current_status(db, source, today)?;
    if current == "converted" {
        return Err(SalesOrdersError::Validation(
            "converted quotes are finalized and cannot be revised".into(),
        ));
    }
    let customer_request = trimmed(req.customer_request.as_deref());
    let is_correction = req.proposed_lines.is_some()
        && customer_request.is_none()
        && req.offer_key.is_none()
        && alternatives::display_line(source)
            .and_then(|l| l.configuration_json.as_ref())
            .and_then(|v| v.get("study"))
            .is_some();
    if current == "accepted" && !is_correction {
        return Err(SalesOrdersError::Validation(
            "accepted quotes are finalized and cannot be revised".into(),
        ));
    }
    if source.customer_document.as_ref().is_some_and(|d| d.editable_copy.is_some()) {
        return Err(SalesOrdersError::Validation(
            "Revise this estimate from its customer copy.".into(),
        ));
    }

    let mut next = source.clone();
    next.status = QuoteStatus::Draft;
    next.quote_date = today;
    next.approved_at = None;
    next.approval_token = None;
    if next.qty_options.iter().any(|option| option.batch.is_some()) {
        if req.lines.is_some() || req.tax_amount.is_some() {
            return Err(SalesOrdersError::Validation(
                "Reopen the build comparison to change quantities or prices.".into(),
            ));
        }
        next.lines.clear();
    }
    for option in &mut next.qty_options {
        option.selected = false;
    }
    if let Some(title) = trimmed(req.title.as_deref()) {
        next.title = title;
    }
    if let Some(notes) = req.notes.as_deref() {
        next.notes = trimmed(Some(notes));
    }
    if let Some(raw) = trimmed(req.valid_until.as_deref()) {
        next.valid_until = parse_date_opt(Some(&raw), "valid_until")?;
    } else if next.valid_until.is_some_and(|d| d < today) {
        next.valid_until = Some(today + chrono::Duration::days(30));
    }
    if let Some(tax) = &req.tax_amount {
        let tax = tax.parse("tax_amount")?;
        if tax < Decimal::ZERO {
            return Err(SalesOrdersError::Validation("tax_amount cannot be negative".into()));
        }
        next.tax_amount = tax.round_dp(2);
    }
    if is_correction {
        if req.lines.is_some()
            || req.tax_amount.is_some()
            || next.valid_until.is_some_and(|d| d < today)
        {
            return Err(SalesOrdersError::Validation(
                "Check the corrected engineering revision, quantity and price before saving."
                    .into(),
            ));
        }
        let lines = req.proposed_lines.ok_or_else(|| {
            SalesOrdersError::Validation(
                "Check the corrected engineering revision, quantity and price before saving."
                    .into(),
            )
        })?;
        next.lines = reply::correction_lines(db, source, lines, today)?;
        next.mode = QuoteMode::StandardLines;
        next.qty_options.clear();
    } else if req.proposed_lines.is_some() || req.offer_key.is_some() || customer_request.is_some() {
        let invalid = || {
            SalesOrdersError::Validation("Start the revised offer from a current customer reply.".into())
        };
        if current != "sent"
            || source.status != QuoteStatus::Sent
            || req.lines.is_some()
            || req.tax_amount.is_some()
            || customer_request.as_ref().is_none_or(|msg| msg.len() > 8192)
            || next.valid_until.is_some_and(|d| d < today)
        {
            return Err(invalid());
        }
        reply::check_offer(db, source, req.offer_key.as_deref().ok_or_else(invalid)?)?;
        let lines = req.proposed_lines.ok_or_else(invalid)?;
        next.lines = reply::proposed_lines(db, source, lines, today)?;
        next.mode = QuoteMode::StandardLines;
        next.qty_options.clear();
    } else if let Some(overrides) = req.lines {
        if overrides.is_empty() {
            return Err(SalesOrdersError::Validation(
                "quote lines override must contain at least one line".into(),
            ));
        }
        let mut rebuilt = Vec::with_capacity(overrides.len());
        for (index, line) in overrides.into_iter().enumerate() {
            let qty = line.qty.parse("qty")?;
            let unit_price = line.unit_price.parse("unit_price")?;
            if qty <= Decimal::ZERO {
                return Err(SalesOrdersError::Validation(format!(
                    "line {} qty must be greater than zero",
                    index + 1
                )));
            }
            if unit_price < Decimal::ZERO {
                return Err(SalesOrdersError::Validation(format!(
                    "line {} unit_price cannot be negative",
                    index + 1
                )));
            }
            let unit = match trimmed(line.unit.as_deref()) {
                Some(raw) => Unit::parse(&raw)?,
                None => Unit::Ea,
            };
            let unit_price = unit_price.round_dp(2);
            rebuilt.push(QuoteLineRecord {
                line_no: u32::try_from(index + 1).unwrap_or(u32::MAX),
                item_id: trimmed(line.item_id.as_deref()).map(PartId::new),
                description: line.description.trim().to_string(),
                qty,
                unit,
                unit_price,
                line_total: (qty * unit_price).round_dp(2),
                taxable: line.taxable,
                configuration_json: None,
                configured_sku: None,
                configured_file_id: None,
                is_configured_mto: false,
                configured_bom_json: None,
                configured_routing_json: None,
            });
        }
        next.lines = configuration::price_basis(db, &company, rebuilt)?;
    }

    let saved = save_revision_checked(
        db,
        caller.actor,
        &stored,
        next,
        trimmed(req.reason.as_deref()),
        customer_request,
        is_correction,
    )?;
    Ok(SalesOrdersOutcome::ok(json!({
        "revision": saved.revision,
        "lifecycle_status": "draft",
        "quote": saved,
    })))
}

fn grand_total(quote: &QuoteEstimateRecord) -> Option<Decimal> {
    let subtotal = match quote.mode {
        QuoteMode::MutuallyExclusiveQtyBreaks if !quote.qty_options.is_empty() => {
            quote.qty_options.iter().find(|o| o.selected).map(|o| o.total_price)
        }
        _ => Some(quote.lines.iter().map(|l| l.line_total).sum()),
    };
    subtotal.map(|amount| (amount + quote.tax_amount).round_dp(2))
}

/// Revisions the customer's copy holds from before the quote came into the workspace, with the
/// totals the copy shows.
fn earlier_copy_revisions(first: &QuoteEstimateRecord) -> Vec<Value> {
    let Some(revisions) = first
        .customer_document
        .as_ref()
        .and_then(|document| document.editable_copy.as_ref())
        .and_then(|copy| copy["revisions"].as_array())
    else {
        return Vec::new();
    };
    let amount = |value: &Value| {
        value.as_str().and_then(|text| text.trim().parse::<Decimal>().ok()).unwrap_or_default()
    };
    revisions
        .iter()
        .enumerate()
        .filter(|(_, revision)| revision["revision"].as_u64().is_some_and(|n| n < u64::from(first.revision)))
        .map(|(index, revision)| {
            let fields = &revision["fields"];
            let subtotal: Decimal = fields["lines"]
                .as_array()
                .map(|lines| {
                    lines.iter().map(|line| (amount(&line["quantity"]) * amount(&line["unitPrice"])).round_dp(2)).sum()
                })
                .unwrap_or_default();
            json!({
                "revision": revision["revision"],
                "title": fields["job"],
                "quote_date": fields["date"],
                "valid_until": fields["dueDate"].as_str().filter(|day| !day.is_empty()),
                "lifecycle_status": "revised",
                "option_count": 0,
                "tax_amount": format!("{:.2}", amount(&fields["tax"])),
                "grand_total": format!("{:.2}", subtotal + amount(&fields["tax"])),
                "notes": fields["notes"],
                "revised_at": revisions.get(index + 1).map(|next| next["savedAt"].clone()),
            })
        })
        .collect()
}

/// Every revision of one quote, earliest first, each with when it was sent and answered. An
/// estimate that arrived with earlier revisions in its customer copy lists those first.
pub fn quote_revisions(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    quote_id: &str,
    query: QuoteRevisionsQuery,
) -> SalesOrdersResult<SalesOrdersOutcome> {
    let company = resolve_company_code(db, caller.actor, query.company.as_deref())?;
    enforce_read(caller.as_ledger_caller(), &company)?;
    let stored = load(db, &company, quote_id)?;
    let today = business_date(Utc::now(), query.utc_offset_minutes);
    let mut events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(QUOTE_AGG.to_string()),
        aggregate_id: Some(stored.data.id.clone()),
        ..Default::default()
    })?;
    events.sort_by_key(|event| event.seq);

    let describe = |quote: &QuoteEstimateRecord, status: &str| {
        let study = alternatives::display_line(quote)
            .and_then(|l| l.configuration_json.as_ref())
            .and_then(|cfg| cfg.get("study"));
        json!({
            "revision": quote.revision,
            "title": quote.title,
            "quote_date": quote.quote_date,
            "valid_until": quote.valid_until,
            "lifecycle_status": status,
            "option_count": quote.qty_options.len(),
            "tax_amount": format!("{:.2}", quote.tax_amount),
            "grand_total": grand_total(quote).map(|total| format!("{total:.2}")),
            "notes": quote.notes,
            "lines": quote.lines,
            "study": study,
        })
    };
    let mut revisions = Vec::new();
    let mut moments = serde_json::Map::new();
    let mut first = Some(&stored.data);
    for event in events {
        match event.event_type.as_str() {
            EV_REVISED => {
                let revised: Revised = serde_json::from_value(event.payload)
                    .map_err(|e| SalesOrdersError::Internal(format!("reading revision: {e}")))?;
                if first.take().is_some() {
                    revisions.extend(earlier_copy_revisions(&revised.previous));
                }
                let mut entry = describe(&revised.previous, "revised");
                for (key, value) in std::mem::take(&mut moments) {
                    entry[key] = value;
                }
                entry["revised_at"] = json!(revised.revised_at);
                revisions.push(entry);
                if let Some(request) = revised.customer_request {
                    moments.insert("customer_request".into(), json!(request));
                }
                if let Some(reason) = revised.reason {
                    moments.insert("reason".into(), json!(reason));
                }
            }
            EV_SENT | EV_ACCEPTED | EV_EXPIRED | EV_CONVERTED => {
                let step: Transition = serde_json::from_value(event.payload)
                    .map_err(|e| SalesOrdersError::Internal(format!("reading quote history: {e}")))?;
                moments.insert(format!("{}_at", step.to_status), json!(step.occurred_at));
                if let Some(email) = step.recipient_email {
                    moments.insert("recipient_email".into(), json!(email));
                }
                if let Some(po) = step.customer_po {
                    moments.insert("customer_po".into(), json!(po));
                }
            }
            _ => {}
        }
    }
    if let Some(only) = first {
        revisions.extend(earlier_copy_revisions(only));
    }
    let status = current_status(db, &stored.data, today)?;
    let mut latest = describe(&stored.data, &status);
    for (key, value) in moments {
        latest[key] = value;
    }
    revisions.push(latest);
    Ok(SalesOrdersOutcome::ok(json!({
        "company": company.as_str(),
        "quote_id": stored.data.id,
        "revision": stored.data.revision,
        "revisions": revisions,
    })))
}
