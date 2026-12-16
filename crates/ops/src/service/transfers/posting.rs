//! Validate each transfer against the same commitments as the stock movements it records.
use super::*;
use bomcad_erp_core::{EventFilter, InMemoryEventStore};

pub(super) enum Action {
    New { dispatch: bool },
    Existing,
}

pub(super) type Posting = (EventEnvelope, StoRow, OpsOutcome);

pub(super) fn post(
    db: &TenantDb,
    action: Action,
    prepare: impl Fn(&dyn EventStore) -> OpsServiceResult<Posting>,
) -> OpsServiceResult<OpsOutcome> {
    db.commit_from_snapshot(
        || {
            let staged = match action {
                Action::New { dispatch: false } => InMemoryEventStore::new(),
                _ => InMemoryEventStore::fork_from(db)?,
            };
            let start = staged.latest_seq()?;
            let posting = prepare(&staged)?;
            let movements = staged.query(&EventFilter {
                since_seq: Some(start),
                ..Default::default()
            })?;
            Ok((movements, posting))
        },
        |tx, (movements, (event, row, mut outcome))| {
            TenantDb::append_events_in_tx(tx, &movements)?;
            let saved = match action {
                Action::New { .. } => save_transfer(tx, event, row, None)?,
                Action::Existing => {
                    let saved = record_transfer(tx, event, row)?;
                    outcome.data["transfer"] = json!(saved);
                    saved
                }
            };
            outcome.data["sto"] = json!(saved);
            Ok(outcome)
        },
    )
}

pub(super) fn update(
    db: &TenantDb,
    caller: OpsCaller<'_>,
    company: Option<&str>,
    id: &str,
    prepare: impl Fn(StoRow, &dyn EventStore) -> OpsServiceResult<Posting>,
) -> OpsServiceResult<OpsOutcome> {
    let company = resolve_company_code(db, caller.actor, company)?;
    enforce_write(
        caller.as_ledger_caller(),
        &company,
        None,
        Permission::PostStock,
    )?;
    let id = id.trim();
    post(db, Action::Existing, |staged| {
        let row = db
            .get_sto(id)?
            .filter(|row| row.company == company)
            .ok_or_else(|| {
                OpsServiceError::NotFound(format!("Stock Transfer Order '{id}' was not found."))
            })?;
        prepare(row, staged)
    })
}
