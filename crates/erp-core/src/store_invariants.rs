//! Shared EventStore append-time invariants enforced identically across
//! `InMemoryEventStore`, `JsonlSqliteStore`, and `TenantDb`.

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use rusqlite::{Connection, params};

use crate::calendar::{FiscalPeriod, PeriodStatus};
use crate::error::{ErpError, ErpResult};
use crate::event::{EventEnvelope, EventId};
use crate::org::CompanyCode;

fn parse_json_decimal(val: &serde_json::Value, field: &str, ev: &EventEnvelope) -> ErpResult<Decimal> {
    match val {
        serde_json::Value::String(s) => s.parse::<Decimal>().map_err(|err| {
            ErpError::Validation(format!(
                "invalid decimal '{field}' on {} ({}): {err}",
                ev.event_type, ev.aggregate_id
            ))
        }),
        serde_json::Value::Number(n) => n.to_string().parse::<Decimal>().map_err(|err| {
            ErpError::Validation(format!(
                "invalid numeric '{field}' on {} ({}): {err}",
                ev.event_type, ev.aggregate_id
            ))
        }),
        _ => Err(ErpError::Validation(format!(
            "expected decimal '{field}' on {} ({})",
            ev.event_type, ev.aggregate_id
        ))),
    }
}

fn validate_stock_event(ev: &EventEnvelope) -> ErpResult<()> {
    let Some(obj) = ev.payload.as_object() else {
        return Ok(());
    };
    let is_forward_qty_movement = matches!(
        ev.event_type.as_str(),
        "stock.received"
            | "stock.issued"
            | "stock.build_completed"
            | "stock.byproduct_received"
            | "stock.transferred"
            | "stock.sto_shipped"
            | "stock.sto_received"
            | "stock.scrapped"
            | "stock.opened"
            | "stock.quarantined"
            | "stock.released"
            | "stock.reserved"
            | "stock.unreserved"
            | "stock.subcontract_issued"
            | "stock.subcontract_received"
    );
    let allows_value_only_adjustment = matches!(
        ev.event_type.as_str(),
        "stock.landed_cost_capitalized" | "stock.revalued" | "stock.reversed"
    );

    if let (Some(qty_val), Some(val_val)) = (obj.get("base_qty"), obj.get("total_value")) {
        let base_qty = parse_json_decimal(qty_val, "base_qty", ev)?;
        let total_value = parse_json_decimal(val_val, "total_value", ev)?;
        if is_forward_qty_movement {
            if base_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "{} ({}) requires positive base_qty, got {base_qty}",
                    ev.event_type, ev.aggregate_id
                )));
            }
            if total_value < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "{} ({}) requires non-negative total_value, got {total_value}",
                    ev.event_type, ev.aggregate_id
                )));
            }
        } else if ev.event_type == "stock.cycle_counted" {
            if base_qty.is_zero() {
                return Err(ErpError::Validation(format!(
                    "stock.cycle_counted ({}) requires non-zero base_qty",
                    ev.aggregate_id
                )));
            }
            if total_value < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "stock.cycle_counted ({}) requires non-negative total_value, got {total_value}",
                    ev.aggregate_id
                )));
            }
        }
    }

    if let Some(deltas) = obj.get("layer_deltas").and_then(|v| v.as_array()) {
        for delta in deltas {
            let Some(dobj) = delta.as_object() else {
                return Err(ErpError::Validation(format!(
                    "invalid layer_delta entry on {} ({})",
                    ev.event_type, ev.aggregate_id
                )));
            };
            if let (Some(qd), Some(vd)) = (dobj.get("qty_delta"), dobj.get("value_delta")) {
                let qty_delta = parse_json_decimal(qd, "qty_delta", ev)?;
                let value_delta = parse_json_decimal(vd, "value_delta", ev)?;
                if matches!(ev.event_type.as_str(), "stock.received" | "stock.opened") {
                    if qty_delta <= Decimal::ZERO || value_delta < Decimal::ZERO {
                        return Err(ErpError::Validation(format!(
                            "{} ({}) layer_delta requires qty_delta > 0 and value_delta >= 0, got qty={qty_delta}, value={value_delta}",
                            ev.event_type, ev.aggregate_id
                        )));
                    }
                } else if !allows_value_only_adjustment
                    && qty_delta.is_zero()
                    && !value_delta.is_zero()
                {
                    return Err(ErpError::Validation(format!(
                        "{} ({}) layer_delta cannot carry value_delta {value_delta} with zero qty_delta",
                        ev.event_type, ev.aggregate_id
                    )));
                }
            }
        }
    }
    Ok(())
}

fn parse_fiscal_period_key(key: &str) -> Option<FiscalPeriod> {
    let (year_s, period_s) = key.split_once('-')?;
    let year: i32 = year_s.parse().ok()?;
    let period: u8 = period_s.parse().ok()?;
    FiscalPeriod::new(year, period).ok()
}

pub fn is_period_event_aggregate(aggregate_type: &str) -> bool {
    matches!(aggregate_type, "period" | "fiscal_period")
}

pub fn is_period_transition_event(event_type: &str) -> bool {
    matches!(
        event_type,
        "period.opened" | "period.soft_closed" | "period.closed" | "period.reopened"
    )
}

/// Applies one fiscal-period event transition through the verified kernel state machine.
pub fn apply_period_event(
    current: PeriodStatus,
    event_type: &str,
    payload: &serde_json::Value,
) -> PeriodStatus {
    let requested = match event_type {
        "period.reopened" | "period.opened" => PeriodStatus::Open,
        "period.soft_closed" => PeriodStatus::SoftClosed,
        "period.closed" => PeriodStatus::Closed,
        _ => match payload
            .get("status")
            .and_then(|v| serde_json::from_value::<PeriodStatus>(v.clone()).ok())
        {
            Some(status) => status,
            None => return current,
        },
    };
    current.transition(requested, event_type == "period.reopened")
}

/// Inclusive range of fiscal period keys whose close blocks postings into `period`
/// (period 12 is also blocked once year-end special periods 13..=16 are closed).
pub fn period_closing_range(period: FiscalPeriod) -> (String, String) {
    let last = if period.period == 12 {
        FiscalPeriod { period: 16, ..period }
    } else {
        period
    };
    (period.key(), last.key())
}

/// Validates event-level invariants enforced at every EventStore append boundary:
/// - Journal events deserialize and balance through `bomcad_erp_kernel::journal::verify_balanced`.
/// - Stock movement payloads reject non-positive forward quantities, negative valuations,
///   and zero-quantity/non-zero-value layer corruption.
/// - Fiscal period transition events carry a valid `YYYY-PP` period key.
pub fn validate_store_events(events: &[EventEnvelope]) -> ErpResult<()> {
    for ev in events {
        if matches!(ev.event_type.as_str(), "journal.posted" | "journal.reversed") {
            let entry: crate::JournalEntry = serde_json::from_value(ev.payload.clone())
                .map_err(|err| {
                    ErpError::Validation(format!(
                        "invalid journal payload on {} ({}): {err}",
                        ev.event_type, ev.aggregate_id
                    ))
                })?;
            let (tx, func) = entry.verify_balanced_posting()?;
            if tx.line_count() == 0 || tx.currency_count() == 0 || func.currency_count() == 0 {
                return Err(ErpError::Validation(format!(
                    "journal entry '{}' has no balanced lines",
                    entry.id
                )));
            }
        } else if ev.aggregate_type == "stock" && ev.event_type.starts_with("stock.") {
            validate_stock_event(ev)?;
        } else if is_period_event_aggregate(&ev.aggregate_type)
            && is_period_transition_event(&ev.event_type)
            && parse_fiscal_period_key(&ev.aggregate_id).is_none()
        {
            return Err(ErpError::Validation(format!(
                "invalid fiscal period key '{}' on {}",
                ev.aggregate_id, ev.event_type
            )));
        }
    }
    Ok(())
}

pub(crate) fn journal_event_period(ev: &EventEnvelope) -> Option<FiscalPeriod> {
    if !matches!(ev.event_type.as_str(), "journal.posted" | "journal.reversed") {
        return None;
    }
    ev.payload
        .get("period")
        .and_then(|v| serde_json::from_value::<FiscalPeriod>(v.clone()).ok())
}

/// Enforces fiscal period close locks against a SQLite `events` table using
/// `bomcad_erp_kernel::period::PeriodState` transitions.
pub fn check_open_period_for_sqlite(
    tx: &Connection,
    company: &CompanyCode,
    period: FiscalPeriod,
) -> ErpResult<()> {
    let (first, last) = period_closing_range(period);
    let mut stmt = tx.prepare_cached(
        "SELECT aggregate_id, event_type, payload_json FROM events
         WHERE company = ?1
           AND aggregate_type IN ('period', 'fiscal_period')
           AND aggregate_id BETWEEN ?2 AND ?3
           AND event_type IN ('period.opened', 'period.soft_closed', 'period.closed', 'period.reopened')
         ORDER BY seq ASC",
    )?;
    let mut states: BTreeMap<String, PeriodStatus> = BTreeMap::new();
    let rows = stmt.query_map(params![company.as_str(), first, last], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (agg_id, event_type, payload_json) = row?;
        let payload: serde_json::Value =
            serde_json::from_str(&payload_json).unwrap_or(serde_json::Value::Null);
        let entry = states.entry(agg_id).or_insert(PeriodStatus::Open);
        *entry = apply_period_event(*entry, &event_type, &payload);
    }
    for (agg_id, status) in states {
        if !status.writable(true) {
            return Err(ErpError::ClosedPeriod {
                company: company.to_string(),
                period: agg_id,
            });
        }
    }
    Ok(())
}

/// Enforces fiscal period close locks for an in-memory event batch, folding
/// prior store events and earlier events in the same batch in sequence.
pub fn check_open_period_for_batch_in_memory(
    existing: &[EventEnvelope],
    events: &[EventEnvelope],
    seen_ids: &BTreeSet<EventId>,
) -> ErpResult<()> {
    let mut has_new_journal = false;
    for ev in events {
        if !seen_ids.contains(&ev.id) && journal_event_period(ev).is_some() {
            has_new_journal = true;
            break;
        }
    }
    if !has_new_journal {
        return Ok(());
    }

    let mut states: BTreeMap<(CompanyCode, String), PeriodStatus> = BTreeMap::new();
    for ev in existing {
        if is_period_event_aggregate(&ev.aggregate_type)
            && is_period_transition_event(&ev.event_type)
        {
            let entry = states
                .entry((ev.company.clone(), ev.aggregate_id.clone()))
                .or_insert(PeriodStatus::Open);
            *entry = apply_period_event(*entry, &ev.event_type, &ev.payload);
        }
    }

    let mut batch_seen = seen_ids.clone();
    for ev in events {
        if !batch_seen.insert(ev.id) {
            continue;
        }
        if is_period_event_aggregate(&ev.aggregate_type)
            && is_period_transition_event(&ev.event_type)
        {
            let entry = states
                .entry((ev.company.clone(), ev.aggregate_id.clone()))
                .or_insert(PeriodStatus::Open);
            *entry = apply_period_event(*entry, &ev.event_type, &ev.payload);
            continue;
        }
        if let Some(period) = journal_event_period(ev) {
            let (first, last) = period_closing_range(period);
            for ((co, agg_id), status) in &states {
                if co == &ev.company
                    && agg_id.as_str() >= first.as_str()
                    && agg_id.as_str() <= last.as_str()
                    && !status.writable(true)
                {
                    return Err(ErpError::ClosedPeriod {
                        company: ev.company.to_string(),
                        period: agg_id.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}
