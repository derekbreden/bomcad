use super::*;

fn de_tax_rate_map<'de, D>(deserializer: D) -> Result<BTreeMap<String, Decimal>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawRate {
        Str(String),
        Float(f64),
        Int(i64),
    }
    let raw: BTreeMap<String, RawRate> = BTreeMap::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let dec = match v {
            RawRate::Str(s) => s
                .trim()
                .trim_end_matches('%')
                .parse::<Decimal>()
                .map_err(serde::de::Error::custom)?,
            RawRate::Float(f) => Decimal::try_from(f).map_err(serde::de::Error::custom)?,
            RawRate::Int(i) => Decimal::from(i),
        };
        out.insert(k, dec);
    }
    Ok(out)
}

/// Batch invoicing selector mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchInvoicingMode {
    /// Bills all unbilled `VisitStatus::Completed` visits on or before `through_date`.
    #[default]
    CompletedVisits,
    /// Bills all active recurring routes whose `next_due_date <= through_date` and advances their schedules.
    RecurringDue,
}

/// Request to generate and post ALL N customer invoices in ONE atomic owner sign-off transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchInvoicingRequest {
    pub batch_id: String,
    #[serde(default)]
    pub mode: BatchInvoicingMode,
    pub invoice_date: NaiveDate,
    /// Cutoff date for completed visits or recurring routes due (defaults to `invoice_date`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_date: Option<NaiveDate>,
    /// Optional explicit subset of `visit_id`s (for `CompletedVisits`) or `route_id`s (for `RecurringDue`).
    #[serde(default)]
    pub filter_ids: Vec<String>,
    /// Optional per-tax-zone decimal tax rates (e.g. `{"NE-OMAHA": "0.07", "NE-SARPY": 0.055}`).
    #[serde(default, deserialize_with = "de_tax_rate_map")]
    pub tax_zone_rates: BTreeMap<String, Decimal>,
    /// Optional invoice ID prefix (defaults to `batch_id` when it already starts with `BATCH-`,
    /// otherwise `format!("BATCH-{}", batch_id)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_prefix: Option<String>,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

/// Summary of a single invoice posted inside a 1-click atomic batch invoicing run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchInvoicedItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    pub invoice_id: String,
    pub journal_entry_id: String,
    pub customer_id: String,
    pub customer_name: String,
    pub property_id: String,
    pub route_ids: Vec<String>,
    pub visit_ids: Vec<String>,
    pub revenue_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_zone: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
}

/// Result of an atomic batch invoicing run (all N invoices posted under 1 sign-off!).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchInvoicingResult {
    pub batch_id: String,
    pub mode: BatchInvoicingMode,
    pub invoice_date: NaiveDate,
    pub idempotent_replay: bool,
    pub invoice_count: usize,
    pub billed_visit_count: usize,
    pub advanced_route_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_grand_total: Decimal,
    pub invoices: Vec<BatchInvoicedItem>,
}

/// Exact payload schema expected by `builds_sales::list_customer_invoices` (`books.invoice_recorded`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BatchInvoiceMetaPayload {
    invoice_id: String,
    date: NaiveDate,
    due_date: NaiveDate,
    customer_id: String,
    customer_name: String,
    shipment_id: Option<String>,
    estimate_id: Option<String>,
    revenue_account: AccountCode,
    lines: Vec<InvoiceLineInput>,
    #[serde(with = "rust_decimal::serde::str")]
    subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    tax_amount: Decimal,
    tax_note: String,
    #[serde(with = "rust_decimal::serde::str")]
    grand_total: Decimal,
    journal_entry_id: String,
}

/// Convenience wrapper for [`run_batch_invoicing`] in `BatchInvoicingMode::CompletedVisits`.
pub fn batch_invoice_completed_visits(
    ws: &BooksWorkspace,
    mut req: BatchInvoicingRequest,
) -> ErpResult<BatchInvoicingResult> {
    req.mode = BatchInvoicingMode::CompletedVisits;
    run_batch_invoicing(ws, req)
}

/// Convenience wrapper for [`run_batch_invoicing`] in `BatchInvoicingMode::RecurringDue`.
pub fn batch_invoice_recurring_due(
    ws: &BooksWorkspace,
    mut req: BatchInvoicingRequest,
) -> ErpResult<BatchInvoicingResult> {
    req.mode = BatchInvoicingMode::RecurringDue;
    run_batch_invoicing(ws, req)
}

pub(super) fn default_batch_invoice_prefix(batch_id: &str) -> String {
    if batch_id
        .get(..6)
        .is_some_and(|head| head.eq_ignore_ascii_case("BATCH-"))
    {
        batch_id.to_string()
    } else {
        format!("BATCH-{batch_id}")
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ServiceBilling {
    #[serde(flatten)]
    request: BatchInvoicingRequest,
    #[serde(default)]
    pub(super) preview: bool,
    pub(super) reviewed_invoices: Option<Vec<BatchInvoicedItem>>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub(super) reviewed_total: Option<Decimal>,
}

pub fn run_batch_invoicing(
    ws: &BooksWorkspace,
    request: BatchInvoicingRequest,
) -> ErpResult<BatchInvoicingResult> {
    bill_service(
        ws,
        ServiceBilling {
            request,
            preview: false,
            reviewed_invoices: None,
            reviewed_total: None,
        },
    )
}

pub(crate) fn bill_service(
    ws: &BooksWorkspace,
    billing: ServiceBilling,
) -> ErpResult<BatchInvoicingResult> {
    let req = billing.request;
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.crm.batch_invoice")?;
    let batch_id = req.batch_id.trim();
    if batch_id.is_empty() {
        return Err(ErpError::Validation("batch_id must not be empty".into()));
    }

    // Strict idempotent replay guard on `batch_id`.
    let prior_batches = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_batch_invoicing".to_string()),
        aggregate_id: Some(batch_id.to_string()),
        event_type: Some("books.batch_invoicing_completed".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior_batches.into_iter().next() {
        let mut prev: BatchInvoicingResult = serde_json::from_value(ev.payload)?;
        prev.idempotent_replay = true;
        return Ok(prev);
    }

    let through_date = req.through_date.unwrap_or(req.invoice_date);
    let filter_set: BTreeSet<String> = req
        .filter_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    // Normalize caller-supplied tax zone rate table (case-insensitive keys).
    let mut zone_rates: BTreeMap<String, Decimal> = BTreeMap::new();
    for (k, &rate) in &req.tax_zone_rates {
        let key = k.trim().to_ascii_uppercase();
        if rate < Decimal::ZERO || rate > Decimal::ONE {
            return Err(ErpError::Validation(format!(
                "tax rate for zone '{k}' must be a decimal fraction between 0 and 1 (got {rate})"
            )));
        }
        zone_rates.insert(key, rate);
    }

    let customers_map: BTreeMap<String, ServiceCustomer> = list_service_customers(ws)?
        .into_iter()
        .map(|c| (c.customer_id.clone(), c))
        .collect();
    let routes_map: BTreeMap<String, RecurringRoute> = list_recurring_routes(ws)?
        .into_iter()
        .map(|r| (r.route_id.clone(), r))
        .collect();
    let catalog = load_accounts_catalog(ws)?;
    let ccy = ws.currency();

    struct PendingBillableLine {
        description: String,
        quantity: Decimal,
        unit_price: Decimal,
        taxable: bool,
    }

    struct PendingCustomerInvoiceGroup {
        customer_id: String,
        property_id: String,
        revenue_account: AccountCode,
        route_ids: BTreeSet<String>,
        visit_ids: Vec<String>,
        routes_to_advance: Vec<(String, NaiveDate, NaiveDate)>,
        lines: Vec<PendingBillableLine>,
    }

    let mut groups: BTreeMap<(String, String, String), PendingCustomerInvoiceGroup> =
        BTreeMap::new();

    let mut expected_owned: Vec<(&'static str, String, u64)> =
        vec![("books_batch_invoicing", batch_id.to_string(), 0)];

    match req.mode {
        BatchInvoicingMode::CompletedVisits => {
            let (visits, versions) = visit_snapshot(ws)?;
            for v in visits {
                if let Some(line) = v.sales_line() {
                    if filter_set.contains(&v.visit_id) {
                        return Err(ErpError::Validation(format!(
                            "Bill job {} on order {}.", v.visit_id, line.order_id
                        )));
                    }
                    continue;
                }
                if v.status != VisitStatus::Completed
                    || v.billed_invoice_id.is_some()
                    || v.visit_date > through_date.min(req.invoice_date)
                {
                    continue;
                }
                if !filter_set.is_empty() && !filter_set.contains(&v.visit_id) {
                    continue;
                }
                let route = routes_map.get(&v.route_id).ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "route '{}' for visit '{}' not found",
                        v.route_id, v.visit_id
                    ))
                })?;
                let charges = jobs::visit_charges(&v, route).collect::<Vec<_>>();
                if !charges.iter().any(|line| round_ccy(line.quantity * line.unit_price, ccy) > Decimal::ZERO) {
                    continue;
                }
                let cust = customers_map.get(&v.customer_id).ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "customer '{}' for visit '{}' not found",
                        v.customer_id, v.visit_id
                    ))
                })?;
                let rev_code = resolve_revenue_account(&catalog, route, cust)?;
                let key = (
                    cust.customer_id.clone(),
                    v.property_id.clone(),
                    rev_code.as_str().to_string(),
                );
                let grp = groups
                    .entry(key)
                    .or_insert_with(|| PendingCustomerInvoiceGroup {
                        customer_id: cust.customer_id.clone(),
                        property_id: v.property_id.clone(),
                        revenue_account: rev_code.clone(),
                        route_ids: BTreeSet::new(),
                        visit_ids: Vec::new(),
                        routes_to_advance: Vec::new(),
                        lines: Vec::new(),
                    });
                grp.route_ids.insert(route.route_id.clone());
                grp.visit_ids.push(v.visit_id.clone());
                expected_owned.push((
                    "books_route_visit",
                    v.visit_id.clone(),
                    versions[&v.visit_id],
                ));

                for item in charges {
                    grp.lines.push(PendingBillableLine {
                        description: format!("{} ({})", item.description, v.visit_date),
                        quantity: item.quantity,
                        unit_price: item.unit_price,
                        taxable: item.taxable,
                    });
                }
            }
        }
        BatchInvoicingMode::RecurringDue => {
            for route in routes_map.values() {
                if route.cadence == RouteCadence::Once
                    || !route.active
                    || route.next_due_date > through_date
                {
                    continue;
                }
                if route.end_date.is_some_and(|end| route.next_due_date > end) {
                    continue;
                }
                if !filter_set.is_empty() && !filter_set.contains(&route.route_id) {
                    continue;
                }
                let cust = customers_map.get(&route.customer_id).ok_or_else(|| {
                    ErpError::NotFound(format!(
                        "customer '{}' for route '{}' not found",
                        route.customer_id, route.route_id
                    ))
                })?;
                if !cust.active {
                    continue;
                }
                let rev_code = resolve_revenue_account(&catalog, route, cust)?;
                let key = (
                    cust.customer_id.clone(),
                    route.property_id.clone(),
                    rev_code.as_str().to_string(),
                );
                let grp = groups
                    .entry(key)
                    .or_insert_with(|| PendingCustomerInvoiceGroup {
                        customer_id: cust.customer_id.clone(),
                        property_id: route.property_id.clone(),
                        revenue_account: rev_code.clone(),
                        route_ids: BTreeSet::new(),
                        visit_ids: Vec::new(),
                        routes_to_advance: Vec::new(),
                        lines: Vec::new(),
                    });
                grp.route_ids.insert(route.route_id.clone());
                let next_due =
                    advance_cadence_date(route.next_due_date, route.cadence, route.day_of_week);
                grp.routes_to_advance
                    .push((route.route_id.clone(), route.next_due_date, next_due));
                for item in &route.line_items {
                    grp.lines.push(PendingBillableLine {
                        description: format!("{} (due {})", item.description, route.next_due_date),
                        quantity: item.quantity,
                        unit_price: item.unit_price,
                        taxable: item.taxable,
                    });
                }
            }
        }
    }

    if req.mode == BatchInvoicingMode::CompletedVisits
        && !filter_set.is_empty()
        && groups.values().map(|g| g.visit_ids.len()).sum::<usize>() != filter_set.len()
    {
        return Err(ErpError::Validation("A selected visit is already billed or no longer ready. Refresh the list and review the remaining visits.".into()));
    }
    if groups.is_empty() {
        return Err(ErpError::Validation(format!(
            "Nothing is ready to bill through {through_date}."
        )));
    }

    let prefix = req
        .invoice_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| default_batch_invoice_prefix(batch_id));

    let engine = build_finance_engine(ws)?;
    let seller_info = company_party_info(ws);

    let mut all_events: Vec<EventEnvelope> = Vec::new();
    let mut billed_items: Vec<BatchInvoicedItem> = Vec::with_capacity(groups.len());

    let mut total_subtotal = Decimal::ZERO;
    let mut total_tax = Decimal::ZERO;
    let mut total_grand = Decimal::ZERO;
    let mut billed_visit_count = 0usize;
    let mut advanced_route_count = 0usize;

    for (idx, grp) in groups.into_values().enumerate() {
        let cust = &customers_map[&grp.customer_id];
        let prop = cust
            .properties
            .iter()
            .find(|p| p.property_id == grp.property_id);

        let inv_id = format!("{prefix}-{:03}", idx + 1);
        let due_date = req.invoice_date + chrono::Duration::days(cust.payment_terms_days as i64);

        let (tax_zone, tax_rate, tax_note_base) = resolve_tax_zone_rate(cust, prop, &zone_rates);

        let mut subtotal = Decimal::ZERO;
        let mut taxable_subtotal = Decimal::ZERO;
        let mut inv_lines_input = Vec::with_capacity(grp.lines.len());
        let mut tax_lines = Vec::with_capacity(grp.lines.len());

        for (l_idx, bl) in grp.lines.iter().enumerate() {
            let lt = round_ccy(bl.quantity * bl.unit_price, ccy);
            subtotal += lt;
            let line_tax_rate = if bl.taxable { tax_rate } else { Decimal::ZERO };
            if bl.taxable {
                taxable_subtotal += lt;
            }
            inv_lines_input.push(InvoiceLineInput {
                part_id: grp.property_id.clone(),
                description: bl.description.clone(),
                quantity: bl.quantity,
                unit_price: bl.unit_price,
                is_service: true,
            });
            tax_lines.push(TaxInvoiceLine {
                line_no: (l_idx + 1) as u32,
                part_id: PartId::new(&grp.property_id),
                description: bl.description.clone(),
                quantity: bl.quantity,
                unit: Unit::Ea,
                unit_price: bl.unit_price,
                line_total: lt,
                commodity_code: None,
                tax_category: if bl.taxable && tax_rate > Decimal::ZERO {
                    "TAXABLE".to_string()
                } else {
                    "EXEMPT".to_string()
                },
                tax_rate: line_tax_rate,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            });
        }

        let tax_amount = round_ccy(taxable_subtotal * tax_rate, ccy);
        let grand_total = subtotal + tax_amount;
        if grand_total <= Decimal::ZERO {
            continue;
        }
        let tax_note = if tax_amount > Decimal::ZERO {
            tax_note_base
        } else if cust.tax_exempt {
            tax_note_base
        } else {
            "No sales tax charged".to_string()
        };

        let tax_inv = TaxInvoice {
            invoice_id: inv_id.clone(),
            company: ws.company().clone(),
            series: "SRV".to_string(),
            folio: inv_id.clone(),
            kind: InvoiceKind::Standard,
            issue_datetime: date_to_utc(req.invoice_date),
            due_date,
            currency: ccy,
            fx_rate_to_functional: Decimal::ONE,
            seller: seller_info.clone(),
            buyer: PartyTaxInfo {
                legal_name: cust.name.clone(),
                tax_id: cust.customer_id.clone(),
                country_iso2: "US".to_string(),
                postal_code: prop.map(|p| p.postal_code.clone()).unwrap_or_default(),
                state: prop.map(|p| p.state.clone()).unwrap_or_default(),
                city: prop.map(|p| p.city.clone()).unwrap_or_default(),
                street: prop.map(|p| p.street.clone()).unwrap_or_default(),
                tax_regime: tax_zone.clone(),
                email: cust.email.clone(),
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: cust.exemption_cert_no.clone(),
            },
            payment_terms: bomcad_docs_pdf::payment_terms_label(cust.payment_terms_days),
            payment_method: "AR".to_string(),
            payment_form: "card_or_check".to_string(),
            buyer_reference: Some(grp.property_id.clone()),
            export_code: None,
            lines: tax_lines,
            subtotal,
            tax_total: tax_amount,
            withholding_total: Decimal::ZERO,
            grand_total,
            reference_po: None,
            reference_so: Some(batch_id.to_string()),
            wbs_id: None,
            partner_company: None,
        };

        let (posted, ar_events) = engine.prepare_ar_invoice(
            ws.store(),
            &actor,
            &tax_inv,
            ccy,
            Some(grp.revenue_account.clone()),
        )?;
        let je_id = posted.journal.entry.id.clone();
        all_events.extend(ar_events);

        let meta = BatchInvoiceMetaPayload {
            invoice_id: inv_id.clone(),
            date: req.invoice_date,
            due_date,
            customer_id: cust.customer_id.clone(),
            customer_name: cust.name.clone(),
            shipment_id: None,
            estimate_id: None,
            revenue_account: grp.revenue_account.clone(),
            lines: inv_lines_input,
            subtotal,
            tax_amount,
            tax_note,
            grand_total,
            journal_entry_id: je_id.clone(),
        };
        all_events.push(
            EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_invoice",
                &inv_id,
                "books.invoice_recorded",
                serde_json::to_value(&meta)?,
            )
            .with_occurred_at(date_to_utc(req.invoice_date)),
        );
        expected_owned.push(("books_invoice", inv_id.clone(), 0));
        expected_owned.push(("journal", je_id.clone(), 0));

        for vid in &grp.visit_ids {
            all_events.push(
                EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_route_visit",
                    vid,
                    "books.route_visit_billed",
                    serde_json::to_value(&RouteVisitBilledPayload {
                        visit_id: vid.clone(),
                        invoice_id: inv_id.clone(),
                        batch_id: batch_id.to_string(),
                    })?,
                )
                .with_occurred_at(date_to_utc(req.invoice_date)),
            );
            billed_visit_count += 1;
        }

        for (rid, prev_due, next_due) in &grp.routes_to_advance {
            all_events.push(
                EventEnvelope::new(
                    ws.company().clone(),
                    None,
                    &actor.id,
                    BOOKS_WRITER_ID,
                    "books_recurring_route",
                    rid,
                    "books.recurring_route_advanced",
                    serde_json::to_value(&RouteAdvancedPayload {
                        route_id: rid.clone(),
                        previous_due_date: *prev_due,
                        next_due_date: *next_due,
                        batch_id: batch_id.to_string(),
                        invoice_id: inv_id.clone(),
                    })?,
                )
                .with_occurred_at(date_to_utc(req.invoice_date)),
            );
            advanced_route_count += 1;
        }

        total_subtotal += subtotal;
        total_tax += tax_amount;
        total_grand += grand_total;
        billed_items.push(BatchInvoicedItem {
            due_date: Some(due_date),
            invoice_id: inv_id,
            journal_entry_id: je_id,
            customer_id: cust.customer_id.clone(),
            customer_name: cust.name.clone(),
            property_id: grp.property_id,
            route_ids: grp.route_ids.into_iter().collect(),
            visit_ids: grp.visit_ids,
            revenue_account: grp.revenue_account,
            tax_zone,
            subtotal,
            tax_amount,
            grand_total,
        });
    }

    let result = BatchInvoicingResult {
        batch_id: batch_id.to_string(),
        mode: req.mode,
        invoice_date: req.invoice_date,
        idempotent_replay: false,
        invoice_count: billed_items.len(),
        billed_visit_count,
        advanced_route_count,
        total_subtotal,
        total_tax,
        total_grand_total: total_grand,
        invoices: billed_items,
    };

    if result.invoices.is_empty() {
        return Err(ErpError::Validation(
            "These visits have no billable charges.".into(),
        ));
    }
    if billing.preview {
        return Ok(result);
    }
    if billing
        .reviewed_invoices
        .as_ref()
        .is_some_and(|expected| *expected != result.invoices)
        || billing
            .reviewed_total
            .is_some_and(|total| total != result.total_grand_total)
    {
        return Err(ErpError::Validation(
            "These charges have changed. Review the visits again before posting.".into(),
        ));
    }

    all_events.push(
        EventEnvelope::new(
            ws.company().clone(),
            None,
            &actor.id,
            BOOKS_WRITER_ID,
            "books_batch_invoicing",
            batch_id,
            "books.batch_invoicing_completed",
            serde_json::to_value(&result)?,
        )
        .with_occurred_at(date_to_utc(req.invoice_date)),
    );

    let expected: Vec<(&str, &str, u64)> = expected_owned
        .iter()
        .map(|(k, id, ver)| (*k, id.as_str(), *ver))
        .collect();
    ws.store().append_expected_all(&expected, &all_events)?;

    Ok(result)
}
