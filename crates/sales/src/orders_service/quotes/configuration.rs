//! Translate a quotation into the exact batch, cost basis and plant to build.
use super::*;
use bomcad_master::{EntityKind, MasterWriteAction, permissions_for_master_kind};

pub(super) fn customer_item_code(line: &QuoteLineRecord) -> Option<String> {
    let part = line.item_id.as_ref()?.as_str();
    let revision = line
        .configuration_json
        .as_ref()
        .and_then(|cfg| cfg["study"]["toRevision"].as_str());
    Some(revision.map_or_else(|| part.to_owned(), |name| format!("{part} · Rev {name}")))
}

pub(super) fn customer_scope(quote: &QuoteEstimateRecord) -> Vec<String> {
    let requested = super::alternatives::display_line(quote)
        .and_then(|line| line.configuration_json.as_ref())
        .and_then(|cfg| {
            cfg["requested_ship_date"]
                .as_str()?
                .parse::<NaiveDate>()
                .ok()
        })
        .map(|date| format!("Requested ship date {}", date.format("%b %-d, %Y")));
    requested.into_iter().chain(quote.notes.clone()).collect()
}

pub(super) fn is_configured(line: &QuoteLineRecord) -> bool {
    line.is_configured_mto
        || line
            .configured_sku
            .as_deref()
            .is_some_and(|sku| !sku.trim().is_empty())
}

pub(super) fn award_schedule(
    db: &TenantDb,
    quote: &QuoteEstimateRecord,
    requested_plant: Option<&str>,
) -> SalesOrdersResult<(PlantId, i64)> {
    let mut plant = requested_plant.map(str::trim).filter(|id| !id.is_empty());
    let mut days = None;
    for line in quote.lines.iter().filter(|line| is_configured(line)) {
        if let Some(routed) = line
            .configured_routing_json
            .as_ref()
            .and_then(|routing| routing.get("plant"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            if plant.is_some_and(|id| id != routed) {
                return Err(SalesOrdersError::Validation(format!(
                    "Line {} is priced and scheduled for {routed}. Use that plant or check the configuration for a different plant.",
                    line.line_no
                )));
            }
            plant = Some(routed);
        }
        if let Some(duration) = line
            .configuration_json
            .as_ref()
            .and_then(|cfg| cfg.get("lead_days"))
            .and_then(Value::as_i64)
            .filter(|n| (0..=36_500).contains(n))
        {
            days = Some(duration.max(days.unwrap_or_default()));
        }
    }
    let plant = match plant {
        Some(id) => PlantId::new(id),
        None => default_plant_for_company(db, &quote.company)?,
    };
    Ok((plant, days.unwrap_or(14)))
}

pub(super) struct RevisionOrder<'a> {
    pub study: &'a Value,
    pub name: &'a str,
    pub requested: Option<NaiveDate>,
}

pub(super) fn order_dates(
    quote: &QuoteEstimateRecord,
    request: &AwardSalesQuoteRequest,
    today: NaiveDate,
    lead_days: i64,
    selected_qty: Decimal,
    revision: Option<&RevisionOrder<'_>>,
) -> SalesOrdersResult<(NaiveDate, NaiveDate)> {
    let quoted = quote
        .lines
        .first()
        .and_then(|line| line.configuration_json.as_ref())
        .and_then(|cfg| cfg["requested_ship_date"].as_str());
    let quoted = parse_date_opt(quoted, "requested ship date")?;
    let accepted = revision.and_then(|r| r.requested).or(quoted.filter(|_| quote.status == QuoteStatus::Approved));
    if let (Some(reviewed), Some(chosen)) = (accepted, request.requested_ship_date)
        && reviewed != chosen
    {
        return Err(SalesOrdersError::Validation(format!(
            "This offer was accepted for {reviewed}. Keep that date or prepare a new quote."
        )));
    }
    let days = quote
        .qty_options
        .iter()
        .find(|opt| opt.qty == selected_qty)
        .and_then(|opt| opt.lead_time_days)
        .map_or(lead_days, |n| n.max(1) as i64);
    let due = request
        .requested_ship_date
        .or(quoted)
        .unwrap_or_else(|| today + chrono::Duration::days(days));
    if due < today {
        return Err(SalesOrdersError::Validation(
            "Choose today or a future requested ship date.".into(),
        ));
    }
    let start = request.production_start.unwrap_or(today);
    if start < today || start > due {
        return Err(SalesOrdersError::Validation(
            "Start production between today and the requested ship date.".into(),
        ));
    }
    Ok((due, start))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchComponent {
    part_id: String,
    unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    qty_required: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    qty_fixed: Decimal,
}

fn batch_components(study: &Value) -> SalesOrdersResult<Vec<BatchComponent>> {
    let components: Vec<BatchComponent> = serde_json::from_value(study["components"].clone())
        .map_err(|_| {
            SalesOrdersError::Validation("Check the reviewed batch quantities and units.".into())
        })?;
    let mut seen = BTreeSet::new();
    for part in &components {
        if part.part_id.is_empty()
            || part.part_id.trim() != part.part_id
            || !seen.insert(&part.part_id)
            || part.qty_required <= Decimal::ZERO
            || part.qty_required.round_dp(4) != part.qty_required
            || part.qty_fixed < Decimal::ZERO
            || part.qty_fixed.round_dp(4) != part.qty_fixed
            || part.qty_fixed > part.qty_required
        {
            return Err(SalesOrdersError::Validation(format!(
                "Check the batch quantity for {}.",
                part.part_id
            )));
        }
    }
    Ok(components)
}

impl RevisionOrder<'_> {
    pub(super) fn finished_item(
        &self,
        db: &TenantDb,
        caller: SalesOrdersCaller<'_>,
        company: &CompanyCode,
        plant: &PlantId,
        line: &SalesOrderLineRecord,
    ) -> SalesOrdersResult<ItemRecord> {
        enforce_write_any(
            caller.as_ledger_caller(),
            company,
            Some(plant),
            permissions_for_master_kind(EntityKind::Item, MasterWriteAction::Create),
        )?;
        let parent = self.study["partId"].as_str().unwrap_or_default();
        check_item_mmsta_block_db(db, parent, plant.as_str(), "WO")?;
        let components = batch_components(self.study)?;
        let mut item = db.with_reader(|conn| {
            let lookup = |id: &str, unit: Unit| -> ErpResult<ItemRecord> {
                MasterStore::get::<ItemRecord>(conn, id)?
                    .filter(|s| {
                        s.data.company == *company
                            && s.data.base_unit == unit
                            && !s.status.eq_ignore_ascii_case("archived")
                    })
                    .map(|s| s.data)
                    .ok_or_else(|| {
                        ErpError::Validation(format!(
                            "Check the catalog item and unit for {id} before starting this build."
                        ))
                    })
            };
            for component in &components {
                lookup(&component.part_id, component.unit)?;
            }
            lookup(parent, line.unit)
        })?;
        item.id = line.item_id.clone();
        item.sku = item.id.as_str().to_owned();
        item.name = format!(
            "{} · Rev {} · {}",
            item.name,
            self.name,
            line.configuration_json
                .as_ref()
                .and_then(|v| v["quote_id"].as_str())
                .unwrap_or_default()
        );
        item.description = line.description.clone();
        item.revision = Some(Revision::new(self.name));
        item.default_sell_price = line.unit_price;
        item.standard_unit_cost_6dp = material_estimate(self.study)?
            .map_or(Decimal::ZERO, |total| {
                (total / line.qty_ordered).round_dp(6)
            });
        item.plant_mrp.clear();
        item.cad_part_id = None;
        item.cad_file = None;
        item.cad_digest = None;
        Ok(item)
    }
}

fn material_estimate(study: &Value) -> SalesOrdersResult<Option<Decimal>> {
    if study["materialCost"].is_null() {
        return Ok(None);
    }
    study["materialCost"]
        .as_number()
        .and_then(|v| v.to_string().parse::<Decimal>().ok())
        .filter(|value| *value >= Decimal::ZERO)
        .map(Some)
        .ok_or_else(|| SalesOrdersError::Validation("Check the reviewed material estimate.".into()))
}

pub(super) fn reviewed_revision<'a>(
    lines: &'a [QuoteLineRecord],
    lifecycle: &str,
    plant: &PlantId,
    today: NaiveDate,
) -> SalesOrdersResult<Option<RevisionOrder<'a>>> {
    let mut changes = lines.iter().enumerate().filter_map(|(index, line)| {
        let cfg = line.configuration_json.as_ref()?;
        Some((index, line, cfg, cfg.get("study")?))
    });
    let Some((index, line, cfg, study)) = changes.next() else {
        return Ok(None);
    };
    if lifecycle != "accepted" {
        return Err(SalesOrdersError::Validation(
            "Record the customer's acceptance of this revision before creating an order.".into(),
        ));
    }
    if index != 0 || changes.next().is_some() {
        return Err(SalesOrdersError::Validation(
            "Review one production batch per order.".into(),
        ));
    }
    checked_batch(line, cfg, study, plant, today).map(Some)
}

pub(super) fn checked_batch<'a>(
    line: &QuoteLineRecord, cfg: &Value, study: &'a Value, plant: &PlantId, today: NaiveDate,
) -> SalesOrdersResult<RevisionOrder<'a>> {
    let name = study["toRevision"].as_str().unwrap_or("").trim();
    if name.is_empty()
        || !line.is_configured_mto
        || line.item_id.as_ref().map(PartId::as_str) != study["partId"].as_str()
        || study["quantity"].as_u64().map(Decimal::from) != Some(line.qty)
        || study["unit"] != json!(line.unit)
        || study["plant"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && id != plant.as_str())
        || study["components"].as_array().is_none_or(Vec::is_empty)
        || line
            .configured_bom_json
            .as_ref()
            .and_then(|bom| bom.get("lines"))
            != Some(&study["components"])
    {
        return Err(SalesOrdersError::Validation(
            "Check the revision, batch, plant and parts against the engineering review.".into(),
        ));
    }
    let requested = parse_date_opt(cfg["requested_ship_date"].as_str(), "requested ship date")?;
    if requested.is_some_and(|d| d < today) {
        return Err(SalesOrdersError::Validation(
            "The requested ship date has passed. Confirm new terms with the customer.".into(),
        ));
    }
    Ok(RevisionOrder {
        study,
        name,
        requested,
    })
}

pub(super) fn identify_lines(
    lines: &mut [SalesOrderLineRecord],
    quote_id: &str,
    revision: Option<&RevisionOrder<'_>>,
) -> SalesOrdersResult<()> {
    for (index, line) in lines.iter_mut().enumerate() {
        let cfg = line.configuration_json.get_or_insert_with(|| json!({}));
        let fields = cfg.as_object_mut().ok_or_else(|| {
            SalesOrdersError::Validation(format!("Check configuration on line {}.", line.line_no))
        })?;
        fields.remove("pickup_hold");
        fields.insert("quote_id".into(), json!(quote_id));
        if index == 0
            && let Some(change) = revision
        {
            // Finished stock of the parent cannot satisfy this make-to-order revision.
            let sku = format!("{}-{}-{}", line.item_id.as_str(), change.name, quote_id);
            line.item_id = PartId::new(&sku);
            line.configured_sku = Some(sku);
            line.configured_bom_json = Some(json!({ "lines": change.study["components"] }));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MachineTime {
    #[serde(with = "rust_decimal::serde::str")]
    setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    cycle_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    hourly_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    fixed_cost: Decimal,
}

impl MachineTime {
    fn total(&self, quantity: Decimal) -> Option<Decimal> {
        let valid = |v: Decimal, places| v >= Decimal::ZERO && v.scale() <= places;
        if !valid(self.setup_minutes, 3)
            || !valid(self.cycle_minutes, 3)
            || !valid(self.fixed_cost, 2)
            || !valid(self.hourly_rate, 2)
            || self.hourly_rate.is_zero()
            || !quantity.fract().is_zero()
            || !(Decimal::ONE..=Decimal::from(100_000)).contains(&quantity)
        {
            return None;
        }
        let minutes = self
            .cycle_minutes
            .checked_mul(quantity)?
            .checked_add(self.setup_minutes)?;
        if minutes.is_zero() {
            return None;
        }
        minutes
            .checked_mul(self.hourly_rate)?
            .checked_div(Decimal::from(60))?
            .round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
            .checked_add(self.fixed_cost)
    }
}

/// Keep the internal estimate at the date of quotation even if catalog prices change before delivery.
pub(super) fn price_basis(
    db: &TenantDb,
    company: &CompanyCode,
    mut lines: Vec<QuoteLineRecord>,
) -> SalesOrdersResult<Vec<QuoteLineRecord>> {
    for line in &mut lines {
        let Some(cfg) = line
            .configuration_json
            .as_mut()
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        cfg.remove("service_visit_id");
        cfg.remove("pickup_hold");
        if let Some(time) = cfg.get("machine_time") {
            let estimate = serde_json::from_value::<MachineTime>(time.clone())
                .ok()
                .and_then(|inputs| inputs.total(line.qty));
            let other = cfg
                .get("additional_batch_cost")
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<Decimal>().ok());
            if estimate.is_none() || estimate != other || !cfg.contains_key("study") {
                return Err(SalesOrdersError::Validation(format!(
                    "Check the machine time, hourly rate and batch costs for {} units.",
                    line.qty
                )));
            }
        }
        if let Some(study) = cfg.get("study") {
            batch_components(study)?;
            let materials = material_estimate(study)?;
            let extras = cfg
                .get("additional_batch_cost")
                .map_or(Some(Decimal::ZERO), |v| {
                    v.as_str()?
                        .parse::<Decimal>()
                        .ok()
                        .filter(|cost| *cost >= Decimal::ZERO)
                });
            let Some(extra) = extras.filter(|_| line.qty > Decimal::ZERO) else {
                return Err(SalesOrdersError::Validation(
                    "Check the batch quantity and other costs.".into(),
                ));
            };
            cfg.remove("estimated_unit_cost");
            if let Some(materials) = materials {
                let unit = materials
                    .checked_add(extra)
                    .and_then(|v| v.checked_div(line.qty))
                    .ok_or_else(|| {
                        SalesOrdersError::Validation("Check the cost of this batch.".into())
                    })?;
                cfg.insert("estimated_unit_cost".into(), json!(format!("{unit:.6}")));
            }
        } else if line.item_id.is_none()
            && let Some(value) = cfg.get_mut("estimated_unit_cost")
        {
            let cost = value
                .as_str()
                .and_then(|v| v.parse::<Decimal>().ok())
                .filter(|cost| {
                    *cost >= Decimal::ZERO
                        && cost.scale() <= 6
                        && cost.checked_mul(line.qty).is_some()
                })
                .ok_or_else(|| {
                    SalesOrdersError::Validation(format!(
                        "Check the private cost per unit on line {}.",
                        line.line_no
                    ))
                })?;
            *value = json!(cost.to_string());
        }
    }
    db.with_reader(|conn| {
        for line in &mut lines {
            if is_configured(line) {
                continue;
            }
            let Some(part) = &line.item_id else { continue };
            if let Some(map) = line
                .configuration_json
                .as_mut()
                .and_then(Value::as_object_mut)
            {
                map.remove("estimated_unit_cost");
            }
            let Some(item) = MasterStore::get::<ItemRecord>(conn, part.as_str())? else {
                continue;
            };
            if &item.data.company != company || item.data.base_unit != line.unit {
                continue;
            }
            let fields = line.configuration_json.get_or_insert_with(|| json!({}));
            if let Some(map) = fields.as_object_mut() {
                map.insert(
                    "estimated_unit_cost".into(),
                    json!(item.data.standard_unit_cost_6dp.to_string()),
                );
            }
        }
        Ok(())
    })?;
    Ok(lines)
}

/// Only costs tied to a quantity can supply a new unit rate. A batch allowance
/// is entered separately and belongs to the entire new quantity once.
pub(super) fn repeat_estimate(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    company: &CompanyCode,
    customer: &str,
    lines: &mut [QuoteLineRecord],
) -> SalesOrdersResult<()> {
    use super::super::margin::repeat_source;
    use bomcad_master::ItemKind;
    let mut original = None;
    let decimal = |value: &Value| value.as_str()?.parse::<Decimal>().ok();
    for (index, line) in lines.iter_mut().enumerate() {
        let configured = is_configured(line);
        let Some(cfg) = line.configuration_json.as_mut() else { continue };
        let use_recorded = cfg.get("repeat_cost").is_some();
        let allowance = cfg.get("additional_batch_cost");
        if !use_recorded && (allowance.is_none() || cfg.get("study").is_some()) {
            continue;
        }
        let invalid = || SalesOrdersError::Validation(format!(
            "Check the previous order and cost on line {} before saving.", line.line_no
        ));
        if configured || line.qty <= Decimal::ZERO {
            return Err(invalid());
        }
        let fixed = match allowance {
            None => Decimal::ZERO,
            Some(amount) => decimal(amount)
                .filter(|a| index == 0 && *a >= Decimal::ZERO && a.scale() <= 2)
                .ok_or_else(invalid)?,
        };
        let id = cfg["repeat_order_id"].as_str().ok_or_else(invalid)?;
        let part = line.item_id.as_ref().ok_or_else(invalid)?;
        let mut unit_cost = decimal(&cfg["estimated_unit_cost"]).ok_or_else(invalid)?;
        if use_recorded {
            if original.is_none() {
                original = Some(repeat_source(db, caller, company, customer, id)?);
            }
            let (order, margin) = original.as_ref().ok_or_else(invalid)?;
            let number = cfg["repeat_line_no"].as_u64().ok_or_else(invalid)?;
            let source = order.lines.iter().find(|l| u64::from(l.line_no) == number)
                .ok_or_else(invalid)?;
            let cost = margin.lines.iter().find(|l| l.line_no == source.line_no)
                .and_then(|l| l.delivered_cost).ok_or_else(invalid)?;
            let item = db.with_reader(|conn| MasterStore::get::<ItemRecord>(conn, part.as_str()))?
                .ok_or_else(invalid)?;
            if order.id != id || &source.item_id != part || source.unit != line.unit
                || source.is_configured_mto || source.configured_sku.is_some()
                || source.configuration_json.as_ref().is_some_and(|v| v.get("study").is_some())
                || decimal(&cfg["repeat_cost"]["quantity"]) != Some(source.qty_shipped)
                || decimal(&cfg["repeat_cost"]["amount"]) != Some(cost)
                || (matches!(item.data.kind, ItemKind::Service | ItemKind::NonInventory)
                    && !matches!(line.unit, Unit::Hr | Unit::Day))
            {
                return Err(invalid());
            }
            unit_cost = cost.checked_div(source.qty_shipped).ok_or_else(invalid)?;
            cfg["repeat_cost"] = json!({"amount":cost.to_string(), "quantity":source.qty_shipped.to_string()});
        }
        let cost = fixed.checked_div(line.qty)
            .and_then(|per_unit| unit_cost.checked_add(per_unit))
            .filter(|cost| cost.checked_mul(line.qty).is_some())
            .ok_or_else(invalid)?;
        cfg["estimated_unit_cost"] = json!(format!("{cost:.6}"));
    }
    Ok(())
}
