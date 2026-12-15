//! Carry the plant and duration of the quoted routing into the order.
use super::*;

pub(super) fn is_configured(line: &QuoteLineRecord) -> bool {
    line.is_configured_mto
        || line.configured_sku.as_deref().is_some_and(|sku| !sku.trim().is_empty())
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
