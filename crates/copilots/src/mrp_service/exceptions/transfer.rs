use super::{ExceptionExecutionOutcome, MrpCaller, MrpError, MrpResult, enforce_tenant_write};
use bomcad_erp_core::{EventEnvelope, Permission, PlantId};
use bomcad_ops::service::transfers::TransferRoute;
use bomcad_platform_db::{StoRow, TenantDb};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde_json::{Value, json};

pub(super) fn change_transfer(
    db: &TenantDb,
    caller: &MrpCaller,
    mut sto: StoRow,
    action: &str,
    target_date: Option<NaiveDate>,
    reason: &str,
    planning_date: NaiveDate,
    from_source: bool,
) -> MrpResult<ExceptionExecutionOutcome> {
    let destination = PlantId::new(&sto.receiving_plant);
    let source = PlantId::new(&sto.supplying_plant);
    for plant in [&destination, &source] {
        enforce_tenant_write(
            caller,
            &sto.company,
            Some(plant),
            Permission::EditPlanningParams,
        )?;
    }
    let id = &sto.sto_id;
    if !sto.status.eq_ignore_ascii_case("open")
        || bomcad_ledger::inventory_service::sto_remaining_unshipped(&sto) <= Decimal::ZERO
    {
        return Err(MrpError::Conflict(format!(
            "Only unshipped transfers can be changed. Check {id} in Inventory."
        )));
    }

    let mut doc: Value = serde_json::from_str(&sto.payload_json)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| MrpError::Internal(format!("Could not read transfer {id}.")))?;
    let event_type = match action {
        "cancel" => {
            sto.status = "cancelled".into();
            doc["status"] = json!(sto.status);
            "sto.cancelled"
        }
        "expedite" | "defer" | "reschedule" => {
            let requested = target_date.ok_or_else(|| {
                MrpError::Validation(format!("Choose a date for transfer {id}."))
            })?;
            let route = TransferRoute::load(
                db, &sto.company, &sto.part_id, &sto.supplying_plant, &sto.receiving_plant, planning_date,
            ).map_err(|err| MrpError::Internal(err.to_string()))?;
            let (ship, date) = if from_source {
                let first = route.dispatch(requested.max(planning_date));
                if requested != first {
                    return Err(MrpError::Validation(format!("Choose a shipping day on or after {first}.")));
                }
                (requested, route.arrival(requested))
            } else {
                let date = route.delivery(planning_date, Some(requested)).map_err(MrpError::Validation)?;
                (route.ship_by(date), date)
            };
            if let Some(due) = sto.due_date.as_deref().and_then(|d| d.parse::<NaiveDate>().ok()) {
                if action == "defer" && date <= due || action == "expedite" && date >= due {
                    return Err(MrpError::Validation(format!(
                        "Transfer {id} is due {due}. Choose {} date.",
                        if action == "defer" { "a later" } else { "an earlier" },
                    )));
                }
            }
            doc["start_date"] = json!(ship);
            sto.due_date = Some(date.to_string());
            doc["due_date"] = json!(date);
            doc["priority"] = json!(if action == "expedite" {
                "expedite"
            } else {
                "normal"
            });
            "sto.rescheduled"
        }
        _ => {
            return Err(MrpError::Validation(format!(
                "Transfer {id} already exists."
            )));
        }
    };
    let event = EventEnvelope::new(
        sto.company.clone(),
        Some(destination.clone()),
        &caller.actor.id,
        "mrp-exception",
        "sto",
        id,
        event_type,
        json!({ "transfer": doc, "reason": reason }),
    );
    let event_id = event.id.to_string();
    sto.payload_json = doc.to_string();
    sto.updated_at = event.occurred_at.to_rfc3339();
    db.with_writer_tx(|tx| {
        let current = TenantDb::get_sto_in_tx(tx, &sto.sto_id)?;
        if current
            .as_ref()
            .is_none_or(|row| row.updated_seq != sto.updated_seq || row.company != sto.company)
        {
            return Err(bomcad_erp_core::ErpError::ConcurrencyConflict {
                aggregate: sto.sto_id.clone(),
                expected: sto.updated_seq,
                actual: current.map_or(0, |row| row.updated_seq),
            });
        }
        let appended = TenantDb::append_events_in_tx(tx, &[event])?;
        sto.updated_seq = appended.first().and_then(|ev| ev.seq).ok_or_else(|| {
            bomcad_erp_core::ErpError::Validation("Could not save the transfer.".into())
        })?;
        TenantDb::upsert_sto_in_tx(tx, &sto)
    })?;

    Ok(ExceptionExecutionOutcome {
        entity_kind: "stock_transfer_order",
        resolved_id: sto.sto_id,
        plant_id: Some(if from_source { source } else { destination }),
        event_id: Some(event_id),
        updated_doc: doc.clone(),
        created_order_id: None,
        planned_order: None,
        work_order: None,
        purchase_order: None,
        stock_transfer_order: Some(doc),
    })
}
