//! SHA-256 hash chain over `events` rows in a tenant SQLite database.
//!
//! Each event row stores `prev_hash` (the preceding row's `event_hash`, or `GENESIS_EVENT_HASH`
//! for the first row) and `event_hash`, making in-place modification, deletion, or out-of-band
//! insertion inside either open or closed periods detectable on read-only verification.

use std::fmt::Write as _;

use bomcad_erp_core::{ErpError, ErpResult};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// `prev_hash` anchor for the first row in a tenant's event log.
pub const GENESIS_EVENT_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

const MAX_REPORTED_CHAIN_ISSUES: usize = 20;

/// Canonical stored columns hashed into one event's chain link.
pub struct EventChainRow<'a> {
    pub seq: u64,
    pub event_id: &'a str,
    pub schema_version: u32,
    pub occurred_at: &'a str,
    pub recorded_at: &'a str,
    pub company: &'a str,
    pub plant: Option<&'a str>,
    pub actor_id: &'a str,
    pub writer_id: &'a str,
    pub aggregate_type: &'a str,
    pub aggregate_id: &'a str,
    pub correlation_id: Option<&'a str>,
    pub causation_id: Option<&'a str>,
    pub reverses: Option<&'a str>,
    pub git_commit: Option<&'a str>,
    pub event_type: &'a str,
    pub payload_json: &'a str,
}

/// Summary returned by [`verify_event_hash_chain_on_conn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventChainVerification {
    pub verified_events: usize,
    pub head_hash: String,
    pub issues: Vec<String>,
}

/// Computes the deterministic SHA-256 chain hash for one persisted event row.
pub fn compute_event_chain_hash(prev_hash: &str, row: &EventChainRow<'_>) -> String {
    let mut hasher = Sha256::new();
    let feed = |h: &mut Sha256, bytes: &[u8]| {
        h.update((bytes.len() as u64).to_be_bytes());
        h.update(bytes);
    };
    let feed_opt = |h: &mut Sha256, value: Option<&str>| match value {
        Some(s) => {
            h.update([1u8]);
            feed(h, s.as_bytes());
        }
        None => h.update([0u8]),
    };

    feed(&mut hasher, b"bomcad.event.chain");
    feed(&mut hasher, prev_hash.as_bytes());
    hasher.update(row.seq.to_be_bytes());
    feed(&mut hasher, row.event_id.as_bytes());
    hasher.update(row.schema_version.to_be_bytes());
    feed(&mut hasher, row.occurred_at.as_bytes());
    feed(&mut hasher, row.recorded_at.as_bytes());
    feed(&mut hasher, row.company.as_bytes());
    feed_opt(&mut hasher, row.plant);
    feed(&mut hasher, row.actor_id.as_bytes());
    feed(&mut hasher, row.writer_id.as_bytes());
    feed(&mut hasher, row.aggregate_type.as_bytes());
    feed(&mut hasher, row.aggregate_id.as_bytes());
    feed_opt(&mut hasher, row.correlation_id);
    feed_opt(&mut hasher, row.causation_id);
    feed_opt(&mut hasher, row.reverses);
    feed_opt(&mut hasher, row.git_commit);
    feed(&mut hasher, row.event_type.as_bytes());
    feed(&mut hasher, row.payload_json.as_bytes());

    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Returns the most recent `event_hash` in `events`, or [`GENESIS_EVENT_HASH`] when empty.
pub(crate) fn latest_event_hash_in_tx(tx: &Connection) -> ErpResult<String> {
    let latest: Option<String> = tx
        .prepare_cached("SELECT event_hash FROM events ORDER BY seq DESC LIMIT 1")?
        .query_row([], |r| r.get(0))
        .optional()?;
    Ok(latest
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| GENESIS_EVENT_HASH.to_string()))
}

struct StoredRow {
    seq: u64,
    event_id: String,
    schema_version: u32,
    occurred_at: String,
    recorded_at: String,
    company: String,
    plant: Option<String>,
    actor_id: String,
    writer_id: String,
    aggregate_type: String,
    aggregate_id: String,
    correlation_id: Option<String>,
    causation_id: Option<String>,
    reverses: Option<String>,
    git_commit: Option<String>,
    event_type: String,
    payload_json: String,
    prev_hash: String,
    event_hash: String,
}

impl StoredRow {
    fn as_chain_row(&self) -> EventChainRow<'_> {
        EventChainRow {
            seq: self.seq,
            event_id: &self.event_id,
            schema_version: self.schema_version,
            occurred_at: &self.occurred_at,
            recorded_at: &self.recorded_at,
            company: &self.company,
            plant: self.plant.as_deref(),
            actor_id: &self.actor_id,
            writer_id: &self.writer_id,
            aggregate_type: &self.aggregate_type,
            aggregate_id: &self.aggregate_id,
            correlation_id: self.correlation_id.as_deref(),
            causation_id: self.causation_id.as_deref(),
            reverses: self.reverses.as_deref(),
            git_commit: self.git_commit.as_deref(),
            event_type: &self.event_type,
            payload_json: &self.payload_json,
        }
    }
}

fn has_chain_columns(conn: &Connection) -> ErpResult<bool> {
    let mut stmt = conn.prepare("PRAGMA table_info(events)")?;
    let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
    let mut has_prev = false;
    let mut has_hash = false;
    for col in cols {
        let name = col?;
        if name.eq_ignore_ascii_case("prev_hash") {
            has_prev = true;
        } else if name.eq_ignore_ascii_case("event_hash") {
            has_hash = true;
        }
    }
    Ok(has_prev && has_hash)
}

fn read_all_event_rows(conn: &Connection) -> ErpResult<Vec<StoredRow>> {
    let mut stmt = conn.prepare(
        "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant,
                actor_id, writer_id, aggregate_type, aggregate_id, correlation_id,
                causation_id, reverses, git_commit, event_type, payload_json,
                prev_hash, event_hash
         FROM events
         ORDER BY seq ASC",
    )?;
    let mapped = stmt.query_map([], |r| {
        Ok(StoredRow {
            seq: r.get::<_, i64>(0)? as u64,
            event_id: r.get(1)?,
            schema_version: r.get(2)?,
            occurred_at: r.get(3)?,
            recorded_at: r.get(4)?,
            company: r.get(5)?,
            plant: r.get(6)?,
            actor_id: r.get(7)?,
            writer_id: r.get(8)?,
            aggregate_type: r.get(9)?,
            aggregate_id: r.get(10)?,
            correlation_id: r.get(11)?,
            causation_id: r.get(12)?,
            reverses: r.get(13)?,
            git_commit: r.get(14)?,
            event_type: r.get(15)?,
            payload_json: r.get(16)?,
            prev_hash: r.get(17)?,
            event_hash: r.get(18)?,
        })
    })?;
    let mut rows = Vec::new();
    for row in mapped {
        rows.push(row?);
    }
    Ok(rows)
}

/// Backfills `prev_hash` and `event_hash` across all existing rows during migration 5.
pub(crate) fn backfill_event_hash_chain_in_tx(tx: &Connection) -> ErpResult<usize> {
    let rows = read_all_event_rows(tx)?;
    let mut prev = GENESIS_EVENT_HASH.to_string();
    let mut update =
        tx.prepare_cached("UPDATE events SET prev_hash = ?1, event_hash = ?2 WHERE seq = ?3")?;
    for row in &rows {
        let digest = compute_event_chain_hash(&prev, &row.as_chain_row());
        update.execute(params![prev, digest, row.seq as i64])?;
        prev = digest;
    }
    Ok(rows.len())
}

/// Verifies every row in `events` against the SHA-256 hash chain in read-only mode.
pub fn verify_event_hash_chain_on_conn(conn: &Connection) -> ErpResult<EventChainVerification> {
    if !has_chain_columns(conn)? {
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))?;
        if count == 0 {
            return Ok(EventChainVerification {
                verified_events: 0,
                head_hash: GENESIS_EVENT_HASH.to_string(),
                issues: Vec::new(),
            });
        }
        return Ok(EventChainVerification {
            verified_events: 0,
            head_hash: GENESIS_EVENT_HASH.to_string(),
            issues: vec![format!(
                "events table is missing hash-chain columns across {count} stored event(s)"
            )],
        });
    }

    let rows = read_all_event_rows(conn)?;
    let mut expected_prev = GENESIS_EVENT_HASH.to_string();
    let mut issues = Vec::new();

    for row in &rows {
        if row.prev_hash != expected_prev {
            if issues.len() < MAX_REPORTED_CHAIN_ISSUES {
                let stored_short: String = row.prev_hash.chars().take(12).collect();
                let exp_short: String = expected_prev.chars().take(12).collect();
                issues.push(format!(
                    "Event seq #{} ({}) prev_hash mismatch (stored '{stored_short}', expected '{exp_short}')",
                    row.seq, row.event_type
                ));
            }
        }

        let recomputed = compute_event_chain_hash(&expected_prev, &row.as_chain_row());
        if row.event_hash.is_empty() || row.event_hash != recomputed {
            if issues.len() < MAX_REPORTED_CHAIN_ISSUES {
                let stored_short: String = row.event_hash.chars().take(12).collect();
                let exp_short: String = recomputed.chars().take(12).collect();
                issues.push(format!(
                    "Event seq #{} ({}) hash mismatch (stored '{stored_short}', recomputed '{exp_short}')",
                    row.seq, row.event_type
                ));
            }
        }
        expected_prev = if row.event_hash.is_empty() {
            recomputed
        } else {
            row.event_hash.clone()
        };
    }

    Ok(EventChainVerification {
        verified_events: rows.len(),
        head_hash: expected_prev,
        issues,
    })
}

/// Validates the hash chain on `conn` and returns `Err(ErpError::Validation)` on any mismatch.
pub fn require_valid_event_hash_chain(conn: &Connection) -> ErpResult<EventChainVerification> {
    let report = verify_event_hash_chain_on_conn(conn)?;
    if !report.issues.is_empty() {
        return Err(ErpError::Validation(format!(
            "event log hash chain verification failed: {}",
            report.issues.join("; ")
        )));
    }
    Ok(report)
}
