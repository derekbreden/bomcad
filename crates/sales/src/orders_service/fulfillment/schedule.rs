use super::*;
use bomcad_master::{ListQuery, StoredEntity, WorkOrderRecord, WorkOrderStatus};
use bomcad_ops::WorkOrderId;
use bomcad_ops::service::hydration::{hydrate_ops_engine, map_ops_wo_status_to_master};
use chrono::NaiveDate;

struct Change {
    work: StoredEntity<WorkOrderRecord>,
    stream: u64,
}

fn linked_orders(
    db: &TenantDb,
    order: &SalesOrderRecord,
    previous: Option<NaiveDate>,
    due: NaiveDate,
) -> SalesOrdersResult<Vec<Change>> {
    let jobs = db.with_reader(|conn| {
        let mut jobs = vec![];
        let mut query = ListQuery {
            company: Some(order.company.as_str().into()),
            parent_id: Some(order.id.clone()),
            limit: Some(1000),
            ..Default::default()
        };
        loop {
            let page = MasterStore::list::<WorkOrderRecord>(conn, &query)?;
            query.offset += page.items.len();
            jobs.extend(page.items.into_iter().filter(|row| {
                let job = &row.data;
                job.sales_order_id.as_ref() == Some(&order.id)
                    && job.due_date != due
                    && (Some(job.due_date) == previous || job.due_date > due)
                    && !matches!(
                        job.status,
                        WorkOrderStatus::Completed
                            | WorkOrderStatus::Closed
                            | WorkOrderStatus::Cancelled
                    )
            }));
            if query.offset as u64 >= page.total {
                return Ok(jobs);
            }
        }
    })?;
    jobs.into_iter()
        .map(|work| {
            let stream = db
                .query(&EventFilter {
                    aggregate_type: Some("wo".into()),
                    aggregate_id: Some(work.id.clone()),
                    ..Default::default()
                })?
                .len() as u64;
            Ok(Change { work, stream })
        })
        .collect()
}

pub(super) fn save(
    db: &TenantDb,
    caller: SalesOrdersCaller<'_>,
    order: &SalesOrderRecord,
    version: u64,
    previous: Option<NaiveDate>,
    due: NaiveDate,
    reason: &str,
) -> SalesOrdersResult<Vec<String>> {
    let pickup = order.is_pickup_hold();
    let mut jobs = if pickup { vec![] } else { linked_orders(db, order, previous, due)? };
    let mut events = vec![];
    if !jobs.is_empty() {
        let mut ops = hydrate_ops_engine(db, &order.company, "sales")?;
        let draft = InMemoryEventStore::new();
        for change in &mut jobs {
            let job = &mut change.work.data;
            let id = WorkOrderId::new(&job.id);
            let live = ops.work_order(&id);
            if let Some(work) = live {
                if work.planned_due != job.due_date
                    || work.planned_start != job.start_date
                    || matches!(
                        map_ops_wo_status_to_master(&ops, work),
                        WorkOrderStatus::Completed
                            | WorkOrderStatus::Closed
                            | WorkOrderStatus::Cancelled
                    )
                {
                    return Err(SalesOrdersError::Conflict(format!(
                        "{} changed. Refresh production before rescheduling.",
                        job.id
                    )));
                }
            }
            enforce_write(
                caller.as_ledger_caller(),
                &order.company,
                Some(&job.plant_id),
                Permission::ReleaseProduction,
            )
            .map_err(|_| {
                SalesOrdersError::Forbidden(format!(
                    "A production lead must reschedule {} with order {}.",
                    job.id, order.id
                ))
            })?;
            job.start_date = job.start_date.min(due);
            job.due_date = due;
            // Imported plans acquire their production stream when the floor first opens them.
            if live.is_some() {
                let scheduled = ops.reschedule_work_order(
                    &draft,
                    caller.actor,
                    &id,
                    job.start_date,
                    due,
                    reason,
                )?;
                events.extend(scheduled.events);
            }
        }
    }
    let ids: Vec<_> = jobs.iter().map(|change| change.work.id.clone()).collect();
    events.push(EventEnvelope::new(
        order.company.clone(),
        Some(order.plant_id.clone()),
        &caller.actor.id,
        "sales",
        "so",
        &order.id,
        "so.rescheduled",
        json!({
            "sales_order_id": order.id,
            "new_requested_date": due,
            "work_order_ids": ids,
            "reason": reason,
        }),
    ));
    if pickup {
        db.commit_from_snapshot(
            || -> SalesOrdersResult<()> {
                if previous != Some(due) {
                    crate::orders_service::pickup::check_pickup_date(db, caller, order, due)?;
                }
                Ok(())
            },
            |tx, ()| {
                MasterStore::update(tx, order, version)?;
                TenantDb::append_expected_in_tx(tx, &[], &events)?;
                Ok(())
            },
        )?;
        return Ok(ids);
    }
    db.with_writer_tx(|tx| {
        MasterStore::update(tx, order, version)?;
        let mut expected = vec![];
        for Change { work, stream } in &jobs {
            MasterStore::update(tx, &work.data, work.version)?;
            expected.push(("wo", work.id.as_str(), *stream));
        }
        TenantDb::append_expected_in_tx(tx, &expected, &events)?;
        Ok(())
    })?;
    Ok(ids)
}
