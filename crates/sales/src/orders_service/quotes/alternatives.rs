//! Each build option owns one independently costed line. Customer acceptance promotes only that line to the order.
use super::*;

pub(super) fn display_line(quote: &QuoteEstimateRecord) -> Option<&QuoteLineRecord> {
    quote
        .lines
        .first()
        .or_else(|| quote.qty_options.first()?.batch.as_ref())
}

fn invalid(message: &str) -> SalesOrdersError {
    SalesOrdersError::Validation(message.to_owned())
}

pub(super) fn prepare(
    db: &TenantDb,
    quote: &mut QuoteEstimateRecord,
    today: NaiveDate,
) -> SalesOrdersResult<()> {
    if quote.qty_options.is_empty() {
        return Ok(());
    }
    if quote.qty_options.iter().any(|o| o.selected) {
        return Err(invalid(
            "Record the customer's selection only after sending the quote.",
        ));
    }
    if !quote.qty_options.iter().any(|o| o.batch.is_some()) {
        if quote.lines.iter().any(|line| {
            line.configuration_json
                .as_ref()
                .is_some_and(|cfg| cfg.get("study").is_some())
        }) {
            return Err(invalid("Each quantity needs its own engineering study."));
        }
        return Ok(());
    }
    if quote.mode != QuoteMode::MutuallyExclusiveQtyBreaks
        || !quote.lines.is_empty()
        || quote.qty_options.len() < 2
        || !quote.tax_amount.is_zero()
    {
        return Err(invalid(
            "Offer at least two batches as separate choices without extra lines.",
        ));
    }

    let mut quantities = BTreeSet::new();
    let mut shared = None;
    let mut lines = Vec::with_capacity(quote.qty_options.len());
    for option in &mut quote.qty_options {
        let line = option
            .batch
            .take()
            .ok_or_else(|| invalid("Each quantity needs its own engineering study."))?;
        let cfg = line
            .configuration_json
            .as_ref()
            .ok_or_else(|| invalid("Missing build details."))?;
        let study = &cfg["study"];
        let plant = study["plant"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| invalid("Choose a plant for these build quantities."))?;
        configuration::checked_batch(&line, cfg, study, &PlantId::new(plant), today)?;
        if !quantities.insert(option.qty)
            || option.qty != line.qty
            || line.qty <= Decimal::ZERO
            || option.unit_price != line.unit_price
            || line.unit_price <= Decimal::ZERO
            || line.unit_price.round_dp(2) != line.unit_price
            || option.total_price != line.line_total
            || line.qty.checked_mul(line.unit_price) != Some(line.line_total)
            || !option.setup_fee.is_zero()
            || option.lead_time_days.is_some()
            || study["unitPrice"]
                .as_str()
                .and_then(|p| p.parse::<Decimal>().ok())
                != Some(line.unit_price)
            || study["company"] != quote.company.as_str()
            || line
                .configured_routing_json
                .as_ref()
                .and_then(|r| r["plant"].as_str())
                != Some(plant)
            || line.description.trim().is_empty()
        {
            return Err(invalid(
                "Check the quantity, unit price, total and plant for each batch.",
            ));
        }
        let identity = json!([
            line.item_id,
            line.unit,
            line.description,
            study["bomId"],
            study["fromRevision"],
            study["toRevision"],
            study["change"],
            study["plant"],
            study["effectiveDate"],
            study["evidence"]["proposedPart"],
            study["evidence"]["proposedQty"],
            study["evidence"]["plate"],
            study["evidence"]["layout"],
            cfg["machine_time"],
            cfg["requested_ship_date"]
        ]);
        if shared
            .replace(identity.clone())
            .is_some_and(|prior| prior != identity)
        {
            return Err(invalid(
                "Keep the same product, drawing, time estimates and requested ship date for every quantity.",
            ));
        }
        option.option_id = format!("QTY-{}", line.qty.normalize());
        option.label = format!("{} {}", line.qty.normalize(), line.unit);
        lines.push(line);
    }
    let batches = configuration::price_basis(db, &quote.company, lines)?;
    for (option, line) in quote.qty_options.iter_mut().zip(batches) {
        option.batch = Some(line);
    }
    Ok(())
}

pub(super) fn check_award(
    quote: &QuoteEstimateRecord,
    selected_qty: Decimal,
    revision: bool,
    request: &AwardSalesQuoteRequest,
) -> SalesOrdersResult<()> {
    let changed =
        || invalid("Create the order for the exact quantity and terms the customer accepted.");
    let mut selected = quote.qty_options.iter().filter(|o| o.selected);
    let accepted = selected.next();
    if selected.next().is_some() || accepted.is_some_and(|o| o.qty != selected_qty) {
        return Err(changed());
    }
    if !quote.qty_options.iter().any(|o| o.batch.is_some()) {
        if revision && !quote.qty_options.is_empty() {
            return Err(changed());
        }
        return Ok(());
    }
    let chosen = accepted.ok_or_else(changed)?;
    let batch = chosen.batch.as_ref().ok_or_else(changed)?;
    if !revision
        || quote.lines.as_slice() != std::slice::from_ref(batch)
        || !chosen.setup_fee.is_zero()
        || chosen.unit_price != batch.unit_price
        || chosen.qty != batch.qty
        || chosen.total_price != batch.line_total
        || batch.qty.checked_mul(batch.unit_price) != Some(batch.line_total)
        || request.part_id.is_some()
        || !request.line_parts.is_empty()
    {
        return Err(changed());
    }
    Ok(())
}

pub(super) fn customer_pricing(quote: &QuoteEstimateRecord) -> QuotePricing {
    let item = display_line(quote);
    let part_num = item
        .and_then(|l| l.item_id.as_ref())
        .map(|p| p.as_str().to_owned());
    let spec = |key: &str| {
        item?
            .configuration_json
            .as_ref()?
            .get(key)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let revision = item
        .and_then(|l| l.configuration_json.as_ref())
        .and_then(|cfg| cfg["study"]["toRevision"].as_str())
        .map(str::to_owned)
        .or_else(|| spec("revision"));
    let tiers: Vec<PdfQtyBreakTier> = quote
        .qty_options
        .iter()
        .map(|o| PdfQtyBreakTier {
            quantity: o.qty,
            unit_price: production_unit_price(o),
            setup_nre_fee: o.setup_fee,
            lead_time: o.lead_time_days.map(|d| format!("{d} days")),
            notes: if o.selected {
                Some("Accepted".to_owned())
            } else if o.batch.as_ref().is_some_and(|line| line.unit == Unit::Ea) {
                None
            } else {
                Some(o.label.clone())
            },
        })
        .collect();
    QuotePricing::QtyBreakMatrix {
        part_number: part_num,
        part_description: item
            .map(|l| l.description.clone())
            .unwrap_or_else(|| quote.title.clone()),
        revision,
        material_spec: spec("material_spec"),
        finish_spec: spec("finish_spec"),
        setup_nre_amount: None,
        setup_nre_note: None,
        tiers,
    }
}
