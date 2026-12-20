//! Atomic SQLite-backed HTTP `Idempotency-Key` storage on [`TenantDb`].
//!
//! Each mutating request carrying an `Idempotency-Key` header is claimed inside a
//! single `BEGIN IMMEDIATE` transaction keyed by `(actor_id, method, path_query, idem_key)`
//! so concurrent identical retries cannot execute twice and mismatched payloads fail
//! with a conflict. When the handler writes events through [`TenantDb::append_events_in_tx`],
//! the active scope transitions `http_idempotency` from `in_flight` to `committed` inside
//! the same SQLite transaction as the event rows so a crash, lease expiry, or response-save
//! failure can never permit a duplicate write on retry.

use std::cell::RefCell;

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use bomcad_erp_core::{ErpError, ErpResult, EventEnvelope, EventId};

use crate::sqlite_pool::TenantDb;

/// Maximum duration an `in_flight` HTTP idempotency claim blocks retries before a retry may reclaim it.
pub const DEFAULT_IN_FLIGHT_LEASE_SECS: i64 = 300;

/// Clears only expired `in_flight` idempotency claims older than `lease_secs`, preserving
/// active in-flight claims, durable `committed` ledger bindings, and `completed` replay records.
pub(crate) fn clear_stale_in_flight_http_idempotency(
    conn: &Connection,
    lease_secs: i64,
) -> ErpResult<usize> {
    let cutoff = (Utc::now() - Duration::seconds(lease_secs.max(1))).to_rfc3339();
    let deleted = conn.execute(
        "DELETE FROM http_idempotency WHERE status = 'in_flight' AND created_at <= ?1",
        params![cutoff],
    )?;
    Ok(deleted)
}

/// Unique tenant-local scope for an HTTP idempotency key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpIdempotencyScope {
    pub actor_id: String,
    pub method: String,
    pub path_query: String,
    pub key: String,
}

/// Per-execution idempotency binding installed around handler execution so
/// [`TenantDb::append_events_in_tx`] atomically marks the key `committed` with the written events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveHttpIdempotency {
    pub scope: HttpIdempotencyScope,
    pub attempt_id: String,
}

thread_local! {
    static ACTIVE_HTTP_IDEMPOTENCY: RefCell<Option<ActiveHttpIdempotency>> = const { RefCell::new(None) };
}

/// RAII guard restoring the previous thread-local HTTP idempotency binding on drop.
pub struct HttpIdempotencyScopeGuard {
    prev: Option<ActiveHttpIdempotency>,
}

impl Drop for HttpIdempotencyScopeGuard {
    fn drop(&mut self) {
        ACTIVE_HTTP_IDEMPOTENCY.with(|cell| {
            *cell.borrow_mut() = self.prev.take();
        });
    }
}

/// Binds `active` on the current thread until the returned guard is dropped.
pub fn enter_http_idempotency_scope(active: ActiveHttpIdempotency) -> HttpIdempotencyScopeGuard {
    let prev = ACTIVE_HTTP_IDEMPOTENCY.with(|cell| cell.borrow_mut().replace(active));
    HttpIdempotencyScopeGuard { prev }
}

pub(crate) fn current_http_idempotency_scope() -> Option<ActiveHttpIdempotency> {
    ACTIVE_HTTP_IDEMPOTENCY.with(|cell| cell.borrow().clone())
}

/// Atomically records committed event IDs and primary aggregate identity onto the active
/// `http_idempotency` row inside the exact same SQLite transaction that inserts `events`.
pub(crate) fn bind_committed_events_in_tx(
    tx: &Connection,
    events: &[EventEnvelope],
) -> ErpResult<()> {
    if events.is_empty() {
        return Ok(());
    }
    let Some(active) = current_http_idempotency_scope() else {
        return Ok(());
    };
    let scope = &active.scope;
    let existing: Option<(String, Option<String>, Option<String>, Option<String>, Option<String>)> =
        tx.query_row(
            "SELECT status, attempt_id, committed_event_ids, committed_aggregate_type, committed_aggregate_id
             FROM http_idempotency
             WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4",
            params![scope.actor_id, scope.method, scope.path_query, scope.key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;

    let Some((status, stored_attempt, stored_ids_json, stored_agg_type, stored_agg_id)) = existing
    else {
        return Ok(());
    };

    if status == "completed"
        || ((status == "committed" || status == "in_flight")
            && stored_attempt.as_deref() != Some(active.attempt_id.as_str()))
    {
        return Err(ErpError::ConcurrencyConflict {
            aggregate: format!("http_idempotency:{}", scope.key),
            expected: 0,
            actual: 1,
        });
    }

    let mut ids: Vec<String> = stored_ids_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default();
    for ev in events {
        let s = ev.id.to_string();
        if !ids.contains(&s) {
            ids.push(s);
        }
    }
    let primary = events
        .iter()
        .find(|e| e.aggregate_type != "journal")
        .or_else(|| events.iter().find(|e| e.event_type == "journal.posted"))
        .or_else(|| events.first());
    let agg_type = stored_agg_type.or_else(|| primary.map(|e| e.aggregate_type.clone()));
    let agg_id = stored_agg_id.or_else(|| primary.map(|e| e.aggregate_id.clone()));
    let ids_json = serde_json::to_string(&ids)?;

    let updated = tx.execute(
        "UPDATE http_idempotency
         SET status = 'committed',
             attempt_id = ?5,
             committed_event_ids = ?6,
             committed_aggregate_type = ?7,
             committed_aggregate_id = ?8
         WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
           AND attempt_id = ?5
           AND (status = 'in_flight' OR status = 'committed')",
        params![
            scope.actor_id,
            scope.method,
            scope.path_query,
            scope.key,
            active.attempt_id,
            ids_json,
            agg_type,
            agg_id,
        ],
    )?;
    if updated == 0 {
        return Err(ErpError::ConcurrencyConflict {
            aggregate: format!("http_idempotency:{}", scope.key),
            expected: 0,
            actual: 1,
        });
    }
    Ok(())
}

/// Persisted HTTP response replayed when an identical idempotent request is retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpIdempotencyResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// Durable ledger-commit pointer recorded atomically with `events` so retries after an
/// interrupted response save, process restart, or lease expiry recover the original result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpIdempotencyCommittedRecord {
    pub event_ids: Vec<EventId>,
    pub aggregate_type: Option<String>,
    pub aggregate_id: Option<String>,
}

/// Outcome of atomically claiming an HTTP idempotency key before handler execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpIdempotencyClaim {
    /// First execution of this key; caller owns the `in_flight` slot and should finish or abort.
    Acquired,
    /// Identical request already completed; replay the stored response without re-running handler.
    Replay(HttpIdempotencyResponse),
    /// Identical request already committed ledger events atomically, but its HTTP response was
    /// not yet cached; recover the response from the committed events without re-running handler.
    CommittedRecovery(HttpIdempotencyCommittedRecord),
    /// Same key was previously sent with a different request payload hash.
    PayloadMismatch,
    /// Another identical request with this key is currently executing.
    InFlight,
}

impl TenantDb {
    /// Atomically claims `(actor_id, method, path_query, key)` inside a single writer transaction,
    /// reclaiming any `in_flight` claim older than [`DEFAULT_IN_FLIGHT_LEASE_SECS`].
    pub fn begin_http_idempotency(
        &self,
        scope: &HttpIdempotencyScope,
        request_sha256: &str,
    ) -> ErpResult<HttpIdempotencyClaim> {
        let attempt_id = Uuid::now_v7().to_string();
        self.begin_http_idempotency_attempt(
            scope,
            request_sha256,
            &attempt_id,
            DEFAULT_IN_FLIGHT_LEASE_SECS,
        )
    }

    /// Atomically claims `(actor_id, method, path_query, key)` with an explicit `in_flight` lease TTL.
    pub fn begin_http_idempotency_with_lease(
        &self,
        scope: &HttpIdempotencyScope,
        request_sha256: &str,
        lease_secs: i64,
    ) -> ErpResult<HttpIdempotencyClaim> {
        let attempt_id = Uuid::now_v7().to_string();
        self.begin_http_idempotency_attempt(scope, request_sha256, &attempt_id, lease_secs)
    }

    /// Atomically claims `(actor_id, method, path_query, key)` bound to `attempt_id`.
    pub fn begin_http_idempotency_attempt(
        &self,
        scope: &HttpIdempotencyScope,
        request_sha256: &str,
        attempt_id: &str,
        lease_secs: i64,
    ) -> ErpResult<HttpIdempotencyClaim> {
        let now = Utc::now();
        let now_rfc3339 = now.to_rfc3339();
        let stale_cutoff = now - Duration::seconds(lease_secs.max(1));

        self.with_writer_tx(|tx| {
            type ClaimRow = (
                String,
                String,
                Option<i64>,
                Option<String>,
                Option<Vec<u8>>,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            );
            let existing: Option<ClaimRow> = tx
                .query_row(
                    "SELECT request_sha256, status, response_status, content_type, response_body,
                            created_at, committed_event_ids, committed_aggregate_type, committed_aggregate_id
                     FROM http_idempotency
                     WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4",
                    params![scope.actor_id, scope.method, scope.path_query, scope.key],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    },
                )
                .optional()?;

            if let Some((
                stored_hash,
                status,
                resp_status,
                content_type,
                body,
                created_at,
                committed_ids_json,
                committed_agg_type,
                committed_agg_id,
            )) = existing
            {
                if stored_hash != request_sha256 {
                    return Ok(HttpIdempotencyClaim::PayloadMismatch);
                }
                if status == "completed" {
                    let code = resp_status
                        .and_then(|s| u16::try_from(s).ok())
                        .ok_or_else(|| {
                            ErpError::Storage(format!(
                                "corrupt http_idempotency status for key '{}'",
                                scope.key
                            ))
                        })?;
                    return Ok(HttpIdempotencyClaim::Replay(HttpIdempotencyResponse {
                        status: code,
                        content_type,
                        body: body.unwrap_or_default(),
                    }));
                }
                if status == "committed" {
                    let event_ids: Vec<EventId> = committed_ids_json
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|s| Uuid::parse_str(&s).ok().map(EventId))
                        .collect();
                    return Ok(HttpIdempotencyClaim::CommittedRecovery(
                        HttpIdempotencyCommittedRecord {
                            event_ids,
                            aggregate_type: committed_agg_type,
                            aggregate_id: committed_agg_id,
                        },
                    ));
                }
                let is_stale = DateTime::parse_from_rfc3339(&created_at)
                    .map(|dt| dt.with_timezone(&Utc) <= stale_cutoff)
                    .unwrap_or(true);
                if is_stale {
                    tx.execute(
                        "UPDATE http_idempotency
                         SET created_at = ?5, attempt_id = ?6
                         WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
                           AND status = 'in_flight'",
                        params![
                            scope.actor_id,
                            scope.method,
                            scope.path_query,
                            scope.key,
                            now_rfc3339,
                            attempt_id,
                        ],
                    )?;
                    return Ok(HttpIdempotencyClaim::Acquired);
                }
                return Ok(HttpIdempotencyClaim::InFlight);
            }

            tx.execute(
                "INSERT INTO http_idempotency (
                    actor_id, method, path_query, idem_key, request_sha256,
                    status, response_status, content_type, response_body, created_at, attempt_id
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'in_flight', NULL, NULL, NULL, ?6, ?7)",
                params![
                    scope.actor_id,
                    scope.method,
                    scope.path_query,
                    scope.key,
                    request_sha256,
                    now_rfc3339,
                    attempt_id,
                ],
            )?;
            Ok(HttpIdempotencyClaim::Acquired)
        })
    }

    /// Marks an `in_flight` or `committed` idempotency slot completed and persists the response for future replays.
    /// When `attempt_id` is `Some`, only completes the row if it still belongs to that attempt (or is already committed).
    pub fn finish_http_idempotency(
        &self,
        scope: &HttpIdempotencyScope,
        attempt_id: Option<&str>,
        status: u16,
        content_type: Option<&str>,
        body: &[u8],
    ) -> ErpResult<()> {
        self.with_writer_tx(|tx| {
            let updated = match attempt_id {
                Some(aid) => tx.execute(
                    "UPDATE http_idempotency
                     SET status = 'completed', response_status = ?5, content_type = ?6, response_body = ?7
                     WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
                       AND attempt_id = ?8",
                    params![
                        scope.actor_id,
                        scope.method,
                        scope.path_query,
                        scope.key,
                        i64::from(status),
                        content_type,
                        body,
                        aid,
                    ],
                )?,
                None => tx.execute(
                    "UPDATE http_idempotency
                     SET status = 'completed', response_status = ?5, content_type = ?6, response_body = ?7
                     WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
                       AND status = 'committed'",
                    params![
                        scope.actor_id,
                        scope.method,
                        scope.path_query,
                        scope.key,
                        i64::from(status),
                        content_type,
                        body,
                    ],
                )?,
            };
            if updated == 0 && attempt_id.is_some() {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("http_idempotency:{}", scope.key),
                    expected: 0,
                    actual: 1,
                });
            }
            Ok(())
        })
    }

    /// Releases an `in_flight` idempotency slot owned by `attempt_id` (on 5xx server failure or
    /// cancelled task) so the caller can safely retry with the same key. Never removes a successor
    /// attempt's claim after lease takeover or any `committed`/`completed` row.
    pub fn abort_http_idempotency(
        &self,
        scope: &HttpIdempotencyScope,
        attempt_id: &str,
    ) -> ErpResult<bool> {
        self.with_writer_tx(|tx| {
            let deleted = tx.execute(
                "DELETE FROM http_idempotency
                 WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
                   AND status = 'in_flight' AND attempt_id = ?5",
                params![
                    scope.actor_id,
                    scope.method,
                    scope.path_query,
                    scope.key,
                    attempt_id,
                ],
            )?;
            Ok(deleted > 0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_attempt_abort_and_finish_cannot_release_or_overwrite_successor_claim() {
        let db = TenantDb::open_in_memory().unwrap();
        let scope = HttpIdempotencyScope {
            actor_id: "clerk-1".into(),
            method: "POST".into(),
            path_query: "/api/books/ops".into(),
            key: "idem-race-1".into(),
        };
        let hash = "a".repeat(64);

        assert!(matches!(
            db.begin_http_idempotency_attempt(&scope, &hash, "attempt-a", 60)
                .unwrap(),
            HttpIdempotencyClaim::Acquired
        ));
        // Age attempt-a's lease so attempt-b takes over the slot.
        db.with_writer_tx(|tx| {
            tx.execute(
                "UPDATE http_idempotency SET created_at = '2020-01-01T00:00:00Z' WHERE idem_key = ?1",
                params![scope.key],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(matches!(
            db.begin_http_idempotency_attempt(&scope, &hash, "attempt-b", 60)
                .unwrap(),
            HttpIdempotencyClaim::Acquired
        ));

        // Stale attempt-a abort must NOT delete attempt-b's active lock.
        assert!(!db.abort_http_idempotency(&scope, "attempt-a").unwrap());
        // Stale attempt-a finish must fail with concurrency conflict.
        assert!(
            db.finish_http_idempotency(&scope, Some("attempt-a"), 200, None, b"stale")
                .is_err()
        );
        // Attempt-c still sees attempt-b as in-flight.
        assert!(matches!(
            db.begin_http_idempotency_attempt(&scope, &hash, "attempt-c", 60)
                .unwrap(),
            HttpIdempotencyClaim::InFlight
        ));

        // Active owner attempt-b finishes cleanly and future callers replay its response.
        db.finish_http_idempotency(
            &scope,
            Some("attempt-b"),
            200,
            Some("application/json"),
            br#"{"ok":true}"#,
        )
        .unwrap();
        match db
            .begin_http_idempotency_attempt(&scope, &hash, "attempt-d", 60)
            .unwrap()
        {
            HttpIdempotencyClaim::Replay(r) => {
                assert_eq!(r.status, 200);
                assert_eq!(r.body, br#"{"ok":true}"#);
            }
            other => panic!("expected Replay, got {other:?}"),
        }
    }
}
