//! Atomic SQLite-backed HTTP `Idempotency-Key` storage on [`TenantDb`].
//!
//! Each mutating request carrying an `Idempotency-Key` header is claimed inside a
//! single `BEGIN IMMEDIATE` transaction keyed by `(actor_id, method, path_query, idem_key)`
//! so concurrent identical retries cannot execute twice and mismatched payloads fail
//! with a conflict.

use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use bomcad_erp_core::{ErpError, ErpResult};

use crate::sqlite_pool::TenantDb;

/// Maximum duration an `in_flight` HTTP idempotency claim blocks retries before a retry may reclaim it.
pub const DEFAULT_IN_FLIGHT_LEASE_SECS: i64 = 300;

/// Clears only expired `in_flight` idempotency claims older than `lease_secs`, preserving
/// both active in-flight claims from concurrent connections and all `completed` replay records.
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

/// Persisted HTTP response replayed when an identical idempotent request is retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpIdempotencyResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// Outcome of atomically claiming an HTTP idempotency key before handler execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpIdempotencyClaim {
    /// First execution of this key; caller owns the `in_flight` slot and should finish or abort.
    Acquired,
    /// Identical request already completed; replay the stored response without re-running handler.
    Replay(HttpIdempotencyResponse),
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
        self.begin_http_idempotency_with_lease(scope, request_sha256, DEFAULT_IN_FLIGHT_LEASE_SECS)
    }

    /// Atomically claims `(actor_id, method, path_query, key)` with an explicit `in_flight` lease TTL.
    pub fn begin_http_idempotency_with_lease(
        &self,
        scope: &HttpIdempotencyScope,
        request_sha256: &str,
        lease_secs: i64,
    ) -> ErpResult<HttpIdempotencyClaim> {
        let now = Utc::now();
        let now_rfc3339 = now.to_rfc3339();
        let stale_cutoff = now - Duration::seconds(lease_secs.max(1));

        self.with_writer_tx(|tx| {
            let existing: Option<(
                String,
                String,
                Option<i64>,
                Option<String>,
                Option<Vec<u8>>,
                String,
            )> = tx
                .query_row(
                    "SELECT request_sha256, status, response_status, content_type, response_body, created_at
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
                        ))
                    },
                )
                .optional()?;

            if let Some((stored_hash, status, resp_status, content_type, body, created_at)) =
                existing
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
                let is_stale = DateTime::parse_from_rfc3339(&created_at)
                    .map(|dt| dt.with_timezone(&Utc) <= stale_cutoff)
                    .unwrap_or(true);
                if is_stale {
                    tx.execute(
                        "UPDATE http_idempotency
                         SET created_at = ?5
                         WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
                           AND status = 'in_flight'",
                        params![
                            scope.actor_id,
                            scope.method,
                            scope.path_query,
                            scope.key,
                            now_rfc3339,
                        ],
                    )?;
                    return Ok(HttpIdempotencyClaim::Acquired);
                }
                return Ok(HttpIdempotencyClaim::InFlight);
            }

            tx.execute(
                "INSERT INTO http_idempotency (
                    actor_id, method, path_query, idem_key, request_sha256,
                    status, response_status, content_type, response_body, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 'in_flight', NULL, NULL, NULL, ?6)",
                params![
                    scope.actor_id,
                    scope.method,
                    scope.path_query,
                    scope.key,
                    request_sha256,
                    now_rfc3339,
                ],
            )?;
            Ok(HttpIdempotencyClaim::Acquired)
        })
    }

    /// Marks an `in_flight` idempotency slot completed and persists the response for future replays.
    pub fn finish_http_idempotency(
        &self,
        scope: &HttpIdempotencyScope,
        status: u16,
        content_type: Option<&str>,
        body: &[u8],
    ) -> ErpResult<()> {
        self.with_writer_tx(|tx| {
            tx.execute(
                "UPDATE http_idempotency
                 SET status = 'completed', response_status = ?5, content_type = ?6, response_body = ?7
                 WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4",
                params![
                    scope.actor_id,
                    scope.method,
                    scope.path_query,
                    scope.key,
                    i64::from(status),
                    content_type,
                    body,
                ],
            )?;
            Ok(())
        })
    }

    /// Releases an `in_flight` idempotency slot (on 5xx server failure or cancelled task) so the
    /// caller can safely retry with the same key.
    pub fn abort_http_idempotency(&self, scope: &HttpIdempotencyScope) -> ErpResult<()> {
        self.with_writer_tx(|tx| {
            tx.execute(
                "DELETE FROM http_idempotency
                 WHERE actor_id = ?1 AND method = ?2 AND path_query = ?3 AND idem_key = ?4
                   AND status = 'in_flight'",
                params![scope.actor_id, scope.method, scope.path_query, scope.key],
            )?;
            Ok(())
        })
    }
}
