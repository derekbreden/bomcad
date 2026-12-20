use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{ErpError, ErpResult};
use crate::event::{Checkpoint, EventEnvelope, EventId, UpcasterRegistry};
use crate::org::{CompanyCode, PlantId};
use crate::store_invariants::{
    check_open_period_for_batch_in_memory, check_open_period_for_sqlite, journal_event_period,
    validate_store_events,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventFilter {
    pub company: Option<CompanyCode>,
    pub plant: Option<PlantId>,
    pub aggregate_type: Option<String>,
    pub aggregate_id: Option<String>,
    pub event_type: Option<String>,
    pub since_seq: Option<u64>,
    pub from_time: Option<DateTime<Utc>>,
    pub to_time: Option<DateTime<Utc>>,
    pub limit: Option<usize>,
}

impl EventFilter {
    pub fn matches(&self, ev: &EventEnvelope) -> bool {
        if let Some(c) = &self.company {
            if &ev.company != c {
                return false;
            }
        }
        if let Some(p) = &self.plant {
            if ev.plant.as_ref() != Some(p) {
                return false;
            }
        }
        if let Some(at) = &self.aggregate_type {
            if &ev.aggregate_type != at {
                return false;
            }
        }
        if let Some(aid) = &self.aggregate_id {
            if &ev.aggregate_id != aid {
                return false;
            }
        }
        if let Some(et) = &self.event_type {
            if &ev.event_type != et {
                return false;
            }
        }
        if let Some(s) = self.since_seq {
            if ev.seq.unwrap_or(0) <= s {
                return false;
            }
        }
        if let Some(t) = self.from_time {
            if ev.occurred_at < t {
                return false;
            }
        }
        if let Some(t) = self.to_time {
            if ev.occurred_at > t {
                return false;
            }
        }
        true
    }
}

/// Pluggable append-only event store shared by Tier 1 (Git JSONL+SQLite) and Tier 2–4 (the
/// workspace's `bomcad_platform_db::TenantDb`).
pub trait EventStore: Send + Sync {
    /// Atomically appends a batch of events. Duplicate `EventId`s are idempotent (ignored).
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>>;

    /// Optimistic-concurrency append checking aggregate event count equals `expected_version`.
    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let existing = self.query(&EventFilter {
            aggregate_type: Some(aggregate_type.to_string()),
            aggregate_id: Some(aggregate_id.to_string()),
            ..Default::default()
        })?;
        let actual = existing.len() as u64;
        if actual != expected_version {
            return Err(ErpError::ConcurrencyConflict {
                aggregate: format!("{aggregate_type}:{aggregate_id}"),
                expected: expected_version,
                actual,
            });
        }
        self.append(events)
    }

    /// Commit only if every (aggregate type, id, version) still matches at write time.
    /// Custom stores must implement an atomic check before supporting multi-stream writes.
    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        match expected {
            [] => self.append(events),
            &[(kind, id, version)] => self.append_expected(kind, id, version, events),
            _ => Err(ErpError::Storage(
                "store does not support atomic multi-stream version checks".into(),
            )),
        }
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>>;
    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>>;
    fn latest_seq(&self) -> ErpResult<u64>;
    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()>;

    /// Stores with transactional checkpoints save the period boundary and balances together.
    fn commit_close(&self, event: EventEnvelope, cp: &Checkpoint) -> ErpResult<()> {
        self.append(&[event])?;
        self.save_checkpoint(cp)
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>>;

    /// Full ordered read-only snapshot, from which what-if simulations branch.
    fn export_snapshot(&self) -> ErpResult<Vec<EventEnvelope>> {
        self.query(&EventFilter::default())
    }
}

/// Non-mutating staging overlay around an [`EventStore`] so multi-step domain operations
/// (PO receipts + stock movements + GR/IR journals, work-order kits/confirmations/completions
/// + costing journals, MES quality gates) collect all resulting events in memory and commit
/// them in a single atomic [`EventStore::append_expected_all`] batch on the backing store.
pub struct StagingEventStore<'a> {
    backing: &'a dyn EventStore,
    staged: std::sync::Mutex<Vec<EventEnvelope>>,
    expected: std::sync::Mutex<BTreeMap<(String, String), u64>>,
}

impl<'a> StagingEventStore<'a> {
    pub fn new(backing: &'a dyn EventStore) -> Self {
        Self {
            backing,
            staged: std::sync::Mutex::new(Vec::new()),
            expected: std::sync::Mutex::new(BTreeMap::new()),
        }
    }

    /// Record an optimistic-concurrency precondition against the backing store for `commit`.
    pub fn record_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        backing_version: u64,
    ) -> ErpResult<()> {
        let mut exp = self
            .expected
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        exp.entry((aggregate_type.to_string(), aggregate_id.to_string()))
            .or_insert(backing_version);
        Ok(())
    }

    pub fn into_staged(self) -> ErpResult<Vec<EventEnvelope>> {
        self.staged
            .into_inner()
            .map_err(|e| ErpError::Storage(e.to_string()))
    }

    /// Consumes the staging buffer and returns `(events, expected_versions)` so callers using a
    /// direct database transaction can append events and update master rows atomically.
    pub fn into_parts(self) -> ErpResult<(Vec<EventEnvelope>, BTreeMap<(String, String), u64>)> {
        let staged = self
            .staged
            .into_inner()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let expected = self
            .expected
            .into_inner()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        Ok((staged, expected))
    }

    /// Atomically flush every staged event to the backing store, checking all recorded
    /// stream preconditions together in one [`EventStore::append_expected_all`] call.
    pub fn commit(self) -> ErpResult<Vec<EventEnvelope>> {
        let staged = self
            .staged
            .into_inner()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let expected = self
            .expected
            .into_inner()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        if staged.is_empty() {
            return Ok(Vec::new());
        }
        let checks: Vec<(&str, &str, u64)> = expected
            .iter()
            .map(|((kind, id), ver)| (kind.as_str(), id.as_str(), *ver))
            .collect();
        self.backing.append_expected_all(&checks, &staged)
    }
}

impl EventStore for StagingEventStore<'_> {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        let mut g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        g.extend(events.iter().cloned());
        Ok(events.to_vec())
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        self.append_expected_all(&[(aggregate_type, aggregate_id, expected_version)], events)
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let mut g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let mut exp_map = self
            .expected
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        for &(kind, id, exp_ver) in expected {
            let backing_count = self
                .backing
                .query(&EventFilter {
                    aggregate_type: Some(kind.to_string()),
                    aggregate_id: Some(id.to_string()),
                    ..Default::default()
                })?
                .len() as u64;
            let staged_count = g
                .iter()
                .filter(|e| e.aggregate_type == kind && e.aggregate_id == id)
                .count() as u64;
            let actual = backing_count + staged_count;
            if actual != exp_ver {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("{kind}:{id}"),
                    expected: exp_ver,
                    actual,
                });
            }
            exp_map
                .entry((kind.to_string(), id.to_string()))
                .or_insert(backing_count);
        }
        g.extend(events.iter().cloned());
        Ok(events.to_vec())
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        let mut out = self.backing.query(filter)?;
        let g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        for ev in g.iter() {
            if filter.matches(ev) {
                out.push(ev.clone());
            }
        }
        Ok(out)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        if let Some(ev) = self.backing.get(id)? {
            return Ok(Some(ev));
        }
        let g = self
            .staged
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        Ok(g.iter().find(|e| e.id == id).cloned())
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        self.backing.latest_seq()
    }

    fn save_checkpoint(&self, _cp: &Checkpoint) -> ErpResult<()> {
        Err(ErpError::Storage(
            "StagingEventStore does not support save_checkpoint".into(),
        ))
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.backing.latest_checkpoint(company)
    }
}

// ============================================================================
// 1. InMemoryEventStore (Fast branchable what-if simulations & unit tests)
// ============================================================================

#[derive(Default)]
pub struct InMemoryEventStore {
    inner: RwLock<MemInner>,
}

#[derive(Default)]
struct MemInner {
    events: Vec<EventEnvelope>,
    seen: BTreeSet<EventId>,
    checkpoints: Vec<Checkpoint>,
}

impl MemInner {
    fn append(&mut self, events: &[EventEnvelope]) -> Vec<EventEnvelope> {
        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            if self.seen.contains(&ev.id) {
                continue;
            }
            let mut e = ev.clone();
            let seq = (self.events.len() as u64) + 1;
            e.seq = Some(seq);
            self.seen.insert(e.id);
            self.events.push(e.clone());
            appended.push(e);
        }
        appended
    }
}

impl InMemoryEventStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forks a read-only snapshot of any `EventStore` into an isolated mutable what-if branch.
    pub fn fork_from(source: &dyn EventStore) -> ErpResult<Self> {
        let mut snap = source.export_snapshot()?;
        snap.sort_by_key(|ev| ev.seq.unwrap_or(u64::MAX));
        let store = Self::new();
        store.append(&snap)?;
        Ok(store)
    }
}

fn check_version(kind: &str, id: &str, expected: u64, actual: u64) -> ErpResult<()> {
    if actual != expected {
        return Err(ErpError::ConcurrencyConflict {
            aggregate: format!("{kind}:{id}"),
            expected,
            actual,
        });
    }
    Ok(())
}

fn check_sqlite_versions(conn: &Connection, expected: &[(&str, &str, u64)]) -> ErpResult<()> {
    for &(kind, id, version) in expected {
        let actual = conn.query_row(
            "SELECT COUNT(*) FROM events WHERE aggregate_type = ?1 AND aggregate_id = ?2",
            params![kind, id],
            |r| r.get(0),
        )?;
        check_version(kind, id, version, actual)?;
    }
    Ok(())
}

impl EventStore for InMemoryEventStore {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        self.append_expected_all(&[], events)
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        self.append_expected_all(&[(aggregate_type, aggregate_id, expected_version)], events)
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        validate_store_events(events)?;
        let mut g = self
            .inner
            .write()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        for &(kind, id, version) in expected {
            let actual = g.events.iter()
                .filter(|e| e.aggregate_type == kind && e.aggregate_id == id)
                .count() as u64;
            check_version(kind, id, version, actual)?;
        }
        check_open_period_for_batch_in_memory(&g.events, events, &g.seen)?;
        Ok(g.append(events))
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        let g = self
            .inner
            .read()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let mut out: Vec<EventEnvelope> = g
            .events
            .iter()
            .filter(|e| filter.matches(e))
            .cloned()
            .collect();
        if let Some(lim) = filter.limit {
            out.truncate(lim);
        }
        Ok(out)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        let g = self
            .inner
            .read()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        Ok(g.events.iter().find(|e| e.id == id).cloned())
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        let g = self
            .inner
            .read()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        Ok(g.events.len() as u64)
    }

    fn commit_close(&self, event: EventEnvelope, cp: &Checkpoint) -> ErpResult<()> {
        let mut g = self.inner.write().map_err(|e| ErpError::Storage(e.to_string()))?;
        let previous = g.events.iter().filter(|e| e.company == event.company).count();
        cp.validate_close(&event, previous as u64)?;
        if g.append(&[event]).is_empty() {
            return Err(ErpError::Storage("Could not save the period close.".into()));
        }
        g.checkpoints.push(cp.clone());
        Ok(())
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        let mut g = self
            .inner
            .write()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        g.checkpoints.push(cp.clone());
        Ok(())
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        let g = self
            .inner
            .read()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        Ok(g.checkpoints
            .iter()
            .filter(|c| &c.company == company)
            .max_by_key(|c| c.period)
            .cloned())
    }
}

// ============================================================================
// SQLite schema of the JsonlSqliteStore index
// ============================================================================

const SQLITE_SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS events (
    seq            INTEGER PRIMARY KEY AUTOINCREMENT,
    id             TEXT    NOT NULL UNIQUE,
    schema_version INTEGER NOT NULL,
    occurred_at    TEXT    NOT NULL,
    recorded_at    TEXT    NOT NULL,
    company        TEXT    NOT NULL,
    plant          TEXT,
    actor_id       TEXT    NOT NULL,
    writer_id      TEXT    NOT NULL,
    aggregate_type TEXT    NOT NULL,
    aggregate_id   TEXT    NOT NULL,
    correlation_id TEXT,
    causation_id   TEXT,
    reverses       TEXT,
    git_commit     TEXT,
    event_type     TEXT    NOT NULL,
    payload_json   TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_company_agg
    ON events(company, aggregate_type, aggregate_id, seq);
CREATE INDEX IF NOT EXISTS idx_events_type
    ON events(event_type, occurred_at);
CREATE INDEX IF NOT EXISTS idx_events_reverses
    ON events(reverses) WHERE reverses IS NOT NULL;

CREATE TABLE IF NOT EXISTS checkpoints (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    company            TEXT    NOT NULL,
    period_year        INTEGER NOT NULL,
    period_num         INTEGER NOT NULL,
    cutoff_event_id    TEXT    NOT NULL,
    cutoff_occurred_at TEXT    NOT NULL,
    event_count        INTEGER NOT NULL,
    state_hash         TEXT    NOT NULL,
    state_json         TEXT    NOT NULL,
    created_at         TEXT    NOT NULL,
    UNIQUE(company, period_year, period_num)
);

CREATE TABLE IF NOT EXISTS segment_sync (
    rel_path   TEXT PRIMARY KEY,
    byte_len   INTEGER NOT NULL,
    sha256     TEXT    NOT NULL,
    synced_at  TEXT    NOT NULL
);
"#;

fn insert_event_row(tx: &Connection, ev: &EventEnvelope) -> ErpResult<Option<u64>> {
    let payload_json = serde_json::to_string(&ev.payload)?;
    let changed = tx.execute(
        r#"
        INSERT OR IGNORE INTO events (
            id, schema_version, occurred_at, recorded_at, company, plant, actor_id, writer_id,
            aggregate_type, aggregate_id, correlation_id, causation_id, reverses, git_commit,
            event_type, payload_json
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
        "#,
        params![
            ev.id.to_string(),
            ev.schema_version,
            ev.occurred_at.to_rfc3339(),
            ev.recorded_at.to_rfc3339(),
            ev.company.as_str(),
            ev.plant.as_ref().map(|p| p.as_str()),
            ev.actor_id,
            ev.writer_id,
            ev.aggregate_type,
            ev.aggregate_id,
            ev.correlation_id,
            ev.causation_id.map(|u| u.to_string()),
            ev.reverses.map(|u| u.to_string()),
            ev.git_commit,
            ev.event_type,
            payload_json,
        ],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    let seq: i64 = tx.query_row(
        "SELECT seq FROM events WHERE id = ?1",
        params![ev.id.to_string()],
        |r| r.get(0),
    )?;
    Ok(Some(seq as u64))
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventEnvelope> {
    let seq: i64 = row.get(0)?;
    let id_str: String = row.get(1)?;
    let schema_version: u32 = row.get(2)?;
    let occ_str: String = row.get(3)?;
    let rec_str: String = row.get(4)?;
    let company: String = row.get(5)?;
    let plant: Option<String> = row.get(6)?;
    let actor_id: String = row.get(7)?;
    let writer_id: String = row.get(8)?;
    let aggregate_type: String = row.get(9)?;
    let aggregate_id: String = row.get(10)?;
    let correlation_id: Option<String> = row.get(11)?;
    let causation_str: Option<String> = row.get(12)?;
    let reverses_str: Option<String> = row.get(13)?;
    let git_commit: Option<String> = row.get(14)?;
    let event_type: String = row.get(15)?;
    let payload_str: String = row.get(16)?;

    let id = uuid::Uuid::parse_str(&id_str)
        .map(EventId)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?;
    let occurred_at = DateTime::parse_from_rfc3339(&occ_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e)))?;
    let recorded_at = DateTime::parse_from_rfc3339(&rec_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e)))?;
    let causation_id = match causation_str {
        Some(s) => Some(
            uuid::Uuid::parse_str(&s)
                .map(EventId)
                .map_err(|e| rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e)))?,
        ),
        None => None,
    };
    let reverses = match reverses_str {
        Some(s) => Some(
            uuid::Uuid::parse_str(&s)
                .map(EventId)
                .map_err(|e| rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, Box::new(e)))?,
        ),
        None => None,
    };
    let payload: serde_json::Value = serde_json::from_str(&payload_str)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(16, rusqlite::types::Type::Text, Box::new(e)))?;

    Ok(EventEnvelope {
        id,
        seq: Some(seq as u64),
        schema_version,
        occurred_at,
        recorded_at,
        company: CompanyCode(company),
        plant: plant.map(PlantId),
        actor_id,
        writer_id,
        aggregate_type,
        aggregate_id,
        correlation_id,
        causation_id,
        reverses,
        git_commit,
        event_type,
        payload,
    })
}

fn query_sqlite(
    conn: &Connection,
    filter: &EventFilter,
    upcasters: &UpcasterRegistry,
) -> ErpResult<Vec<EventEnvelope>> {
    let mut sql = String::from(
        "SELECT seq, id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
         writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
         git_commit, event_type, payload_json FROM events WHERE 1=1",
    );
    let mut vals: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(c) = &filter.company {
        sql.push_str(" AND company = ?");
        vals.push(c.0.clone().into());
    }
    if let Some(p) = &filter.plant {
        sql.push_str(" AND plant = ?");
        vals.push(p.0.clone().into());
    }
    if let Some(at) = &filter.aggregate_type {
        sql.push_str(" AND aggregate_type = ?");
        vals.push(at.clone().into());
    }
    if let Some(aid) = &filter.aggregate_id {
        sql.push_str(" AND aggregate_id = ?");
        vals.push(aid.clone().into());
    }
    if let Some(et) = &filter.event_type {
        sql.push_str(" AND event_type = ?");
        vals.push(et.clone().into());
    }
    if let Some(s) = filter.since_seq {
        sql.push_str(" AND seq > ?");
        vals.push((s as i64).into());
    }
    if let Some(t) = filter.from_time {
        sql.push_str(" AND occurred_at >= ?");
        vals.push(t.to_rfc3339().into());
    }
    if let Some(t) = filter.to_time {
        sql.push_str(" AND occurred_at <= ?");
        vals.push(t.to_rfc3339().into());
    }
    sql.push_str(" ORDER BY occurred_at ASC, id ASC, seq ASC");
    if let Some(lim) = filter.limit {
        sql.push_str(&format!(" LIMIT {lim}"));
    }

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals), row_to_event)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(upcasters.upcast(r?)?);
    }
    Ok(out)
}

// ============================================================================
// 2. JsonlSqliteStore (Tier 1 Solo/Maker: Git-tracked sharded JSONL + SQLite WAL index)
// ============================================================================

/// Tier 1 store:
/// - Canonical source of truth: conflict-free sharded append-only JSONL files under
///   `<project_root>/ledger/events/YYYY-MM/<writer_id>.jsonl`
/// - Period-close checkpoints under `<project_root>/ledger/checkpoints/<company>-YYYY-MM.checkpoint.json`
/// - Fast gitignored local SQLite WAL query index under `<project_root>/.bomcad/ledger.sqlite`
///   that auto-catches up whenever `git clone`/`pull`/`checkout` changes any JSONL segment.
pub struct JsonlSqliteStore {
    root: PathBuf,
    canon_root: PathBuf,
    events_dir: PathBuf,
    checkpoints_dir: PathBuf,
    index_dir: PathBuf,
    conn: Mutex<Connection>,
    upcasters: UpcasterRegistry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingCloseUndo {
    seg_rel: String,
    seg_prev_len: u64,
    seg_existed: bool,
    cp_filename: String,
    cp_prev_contents: Option<String>,
}

impl JsonlSqliteStore {
    pub fn open(project_root: impl AsRef<Path>) -> ErpResult<Self> {
        Self::open_with_upcasters(project_root, UpcasterRegistry::new())
    }

    pub fn open_with_upcasters(
        project_root: impl AsRef<Path>,
        upcasters: UpcasterRegistry,
    ) -> ErpResult<Self> {
        let root = project_root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        let canon_root = fs::canonicalize(&root)?;
        let events_dir = ensure_no_symlink_dir(&canon_root, &["ledger", "events"])?;
        let checkpoints_dir = ensure_no_symlink_dir(&canon_root, &["ledger", "checkpoints"])?;
        let index_dir = ensure_no_symlink_dir(&canon_root, &[".bomcad"])?;

        for sidecar in [
            "ledger.sqlite",
            "ledger.sqlite-wal",
            "ledger.sqlite-shm",
            "ledger.sqlite-journal",
            "pending_close.json",
        ] {
            ensure_file_no_symlink_confined(&index_dir.join(sidecar), &index_dir, true)?;
        }

        let db_path = index_dir.join("ledger.sqlite");
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SQLITE_SCHEMA)?;

        let store = Self {
            root,
            canon_root,
            events_dir,
            checkpoints_dir,
            index_dir,
            conn: Mutex::new(conn),
            upcasters,
        };
        store.sync_index_from_disk()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn verify_store_dirs(&self) -> ErpResult<()> {
        let ledger_dir = self.canon_root.join("ledger");
        for dir in [
            &ledger_dir,
            &self.events_dir,
            &self.checkpoints_dir,
            &self.index_dir,
        ] {
            let meta = fs::symlink_metadata(dir)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(ErpError::Validation(format!(
                    "symlink or non-directory rejected in ledger store: '{}'",
                    dir.display()
                )));
            }
            let canon = fs::canonicalize(dir)?;
            if !canon.starts_with(&self.canon_root) {
                return Err(ErpError::Validation(format!(
                    "ledger store directory escapes workspace root: '{}'",
                    dir.display()
                )));
            }
        }
        Ok(())
    }

    fn pending_close_path(&self) -> PathBuf {
        self.index_dir.join("pending_close.json")
    }

    fn apply_pending_close_undo(&self, undo: &PendingCloseUndo) -> ErpResult<()> {
        let seg_path = self.events_dir.join(&undo.seg_rel);
        ensure_file_no_symlink_confined(&seg_path, &self.events_dir, true)?;
        if undo.seg_existed {
            if fs::symlink_metadata(&seg_path)
                .map(|m| !m.file_type().is_symlink() && m.is_file())
                .unwrap_or(false)
            {
                let file = OpenOptions::new().write(true).open(&seg_path)?;
                file.set_len(undo.seg_prev_len)?;
                file.sync_data()?;
            }
        } else {
            match fs::symlink_metadata(&seg_path) {
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                    fs::remove_file(&seg_path)?;
                }
                Ok(_) => {
                    return Err(ErpError::Validation(format!(
                        "invalid event segment path in pending close undo: '{}'",
                        seg_path.display()
                    )));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ErpError::Io(e)),
            }
        }

        if undo.cp_filename.is_empty()
            || undo.cp_filename.contains('/')
            || undo.cp_filename.contains('\\')
            || undo.cp_filename.contains('\0')
            || undo.cp_filename.contains("..")
        {
            return Err(ErpError::Validation(format!(
                "invalid checkpoint filename in pending close undo: '{}'",
                undo.cp_filename
            )));
        }
        let cp_path = self.checkpoints_dir.join(&undo.cp_filename);
        ensure_file_no_symlink_confined(&cp_path, &self.checkpoints_dir, true)?;
        if let Some(prev) = &undo.cp_prev_contents {
            let tmp = self.checkpoints_dir.join(format!(
                ".{}.{}.undo.tmp",
                undo.cp_filename,
                uuid::Uuid::new_v4()
            ));
            let res: ErpResult<()> = (|| {
                let mut f = fs::File::create(&tmp)?;
                f.write_all(prev.as_bytes())?;
                f.sync_data()?;
                drop(f);
                fs::rename(&tmp, &cp_path)?;
                Ok(())
            })();
            if let Err(err) = res {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
        } else {
            match fs::symlink_metadata(&cp_path) {
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                    fs::remove_file(&cp_path)?;
                }
                Ok(_) => {
                    return Err(ErpError::Validation(format!(
                        "invalid checkpoint path in pending close undo: '{}'",
                        cp_path.display()
                    )));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ErpError::Io(e)),
            }
        }
        Ok(())
    }

    fn recover_pending_close(&self) -> ErpResult<bool> {
        let pending_path = self.pending_close_path();
        match fs::symlink_metadata(&pending_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(ErpError::Io(e)),
            Ok(_) => {}
        }
        ensure_file_no_symlink_confined(&pending_path, &self.index_dir, false)?;
        let raw = fs::read_to_string(&pending_path)?;
        let undo: PendingCloseUndo = serde_json::from_str(&raw)?;
        self.apply_pending_close_undo(&undo)?;
        fs::remove_file(&pending_path)?;
        Ok(true)
    }

    fn sync_checkpoints_in_tx(&self, tx: &rusqlite::Transaction<'_>) -> ErpResult<()> {
        let mut disk_checkpoints = Vec::new();
        if self.checkpoints_dir.exists() {
            for entry in fs::read_dir(&self.checkpoints_dir)? {
                let path = entry?.path();
                let meta = fs::symlink_metadata(&path)?;
                if meta.file_type().is_symlink() {
                    return Err(ErpError::Validation(format!(
                        "symlink rejected inside ledger/checkpoints: '{}'",
                        path.display()
                    )));
                }
                let canon = fs::canonicalize(&path)?;
                if !canon.starts_with(&self.checkpoints_dir) {
                    return Err(ErpError::Validation(format!(
                        "checkpoint path escapes ledger/checkpoints: '{}'",
                        path.display()
                    )));
                }
                if meta.is_file() && canon.extension().and_then(|e| e.to_str()) == Some("json") {
                    match fs::read_to_string(&canon)
                        .map_err(ErpError::Io)
                        .and_then(|raw| {
                            serde_json::from_str::<Checkpoint>(&raw)
                                .map_err(ErpError::Serialization)
                        }) {
                        Ok(cp) => disk_checkpoints.push(cp),
                        Err(err) => {
                            eprintln!(
                                "[bomcad-erp-core] WARN: ignoring corrupt checkpoint file '{}': {err}",
                                canon.display()
                            );
                        }
                    }
                }
            }
        }
        tx.execute("DELETE FROM checkpoints", [])?;
        for cp in &disk_checkpoints {
            upsert_checkpoint(tx, cp)?;
        }
        Ok(())
    }

    fn sync_events_in_tx(&self, tx: &rusqlite::Transaction<'_>) -> ErpResult<usize> {
        self.verify_store_dirs()?;

        let mut segments = Vec::new();
        collect_jsonl_files(&self.events_dir, &self.events_dir, &mut segments)?;
        segments.sort();

        // Check if any previously indexed file was removed or rewritten (e.g. git checkout).
        let mut existing_map: std::collections::BTreeMap<String, (u64, String)> =
            std::collections::BTreeMap::new();
        {
            let mut stmt = tx.prepare("SELECT rel_path, byte_len, sha256 FROM segment_sync")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for r in rows {
                let (p, len, hash) = r?;
                existing_map.insert(p, (len, hash));
            }
        }

        let mut disk_meta = Vec::new();
        let mut parsed_cache: BTreeMap<String, Vec<EventEnvelope>> = BTreeMap::new();
        let mut needs_full_rebuild = false;
        let mut disk_paths = BTreeSet::new();
        for seg in &segments {
            ensure_file_no_symlink_confined(seg, &self.events_dir, false)?;
            let rel = seg
                .strip_prefix(&self.events_dir)
                .unwrap_or(seg)
                .to_string_lossy()
                .replace('\\', "/");
            let raw_bytes = fs::read(seg)?;
            let raw_len = raw_bytes.len() as u64;
            let raw_hash = format!("{:x}", Sha256::digest(&raw_bytes));

            let properly_terminated = raw_bytes.is_empty() || raw_bytes.ends_with(b"\n");
            let exactly_unchanged = properly_terminated
                && existing_map
                    .get(&rel)
                    .map(|(ol, oh)| *ol == raw_len && oh == &raw_hash)
                    .unwrap_or(false);

            let (len, hash, clean_bytes) = if exactly_unchanged {
                (raw_len, raw_hash, raw_bytes)
            } else {
                let (evs, clean, _truncated) = parse_jsonl_segment_with_tail_recovery(
                    seg,
                    &self.events_dir,
                    &rel,
                    &raw_bytes,
                )?;
                let clean_len = clean.len() as u64;
                let clean_hash = format!("{:x}", Sha256::digest(&clean));
                parsed_cache.insert(rel.clone(), evs);
                (clean_len, clean_hash, clean)
            };

            disk_paths.insert(rel.clone());
            if let Some((old_len, old_hash)) = existing_map.get(&rel) {
                if len < *old_len {
                    needs_full_rebuild = true;
                } else if len == *old_len {
                    if &hash != old_hash {
                        needs_full_rebuild = true;
                    }
                } else {
                    let prefix_hash =
                        format!("{:x}", Sha256::digest(&clean_bytes[..*old_len as usize]));
                    if &prefix_hash != old_hash {
                        needs_full_rebuild = true;
                    }
                }
            }
            disk_meta.push((seg.clone(), rel, len, hash));
        }
        for old_path in existing_map.keys() {
            if !disk_paths.contains(old_path) {
                needs_full_rebuild = true;
            }
        }

        if needs_full_rebuild {
            tx.execute("DELETE FROM events", [])?;
            tx.execute("DELETE FROM segment_sync", [])?;
        }

        let mut loaded = 0usize;
        let mut all_new_events: Vec<EventEnvelope> = Vec::new();
        for (seg_path, rel, len, hash) in &disk_meta {
            let unchanged = !needs_full_rebuild
                && existing_map
                    .get(rel)
                    .map(|(ol, oh)| ol == len && oh == hash)
                    .unwrap_or(false);
            if unchanged {
                continue;
            }
            if let Some(evs) = parsed_cache.remove(rel) {
                all_new_events.extend(evs);
            } else {
                ensure_file_no_symlink_confined(seg_path, &self.events_dir, false)?;
                let raw_bytes = fs::read(seg_path)?;
                let (evs, _, _) = parse_jsonl_segment_with_tail_recovery(
                    seg_path,
                    &self.events_dir,
                    rel,
                    &raw_bytes,
                )?;
                all_new_events.extend(evs);
            }
            tx.execute(
                "INSERT OR REPLACE INTO segment_sync(rel_path, byte_len, sha256, synced_at) VALUES (?1, ?2, ?3, ?4)",
                params![rel, *len as i64, hash, Utc::now().to_rfc3339()],
            )?;
        }

        // Causal deterministic order across offline writer shards before SQLite insert.
        all_new_events.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.cmp(&b.id)));
        for ev in &all_new_events {
            if insert_event_row(tx, ev)?.is_some() {
                loaded += 1;
            }
        }

        Ok(loaded)
    }

    fn sync_target_segments_in_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        events: &[EventEnvelope],
    ) -> ErpResult<()> {
        self.verify_store_dirs()?;

        let mut targets: BTreeMap<PathBuf, (String, String)> = BTreeMap::new();
        for ev in events {
            let bucket = ev.period_bucket();
            let writer = Self::sanitize_writer(&ev.writer_id);
            let seg_dir = self.events_dir.join(&bucket);
            let seg_path = seg_dir.join(format!("{writer}.jsonl"));
            let rel = format!("{bucket}/{writer}.jsonl");
            targets.entry(seg_path).or_insert((bucket, rel));
        }

        let mut existing_evs_all: Vec<EventEnvelope> = Vec::new();
        let mut synced_meta: Vec<(String, u64, String)> = Vec::new();

        for (seg_path, (bucket, rel)) in &targets {
            let synced_row: Option<(u64, String)> = tx
                .query_row(
                    "SELECT byte_len, sha256 FROM segment_sync WHERE rel_path = ?1",
                    params![rel],
                    |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
                )
                .optional()?;

            let seg_dir = self.events_dir.join(bucket);
            match fs::symlink_metadata(&seg_dir) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(ErpError::Validation(format!(
                            "symlink or non-directory rejected in ledger/events: '{}'",
                            seg_dir.display()
                        )));
                    }
                    let canon_dir = fs::canonicalize(&seg_dir)?;
                    if !canon_dir.starts_with(&self.events_dir) {
                        return Err(ErpError::Validation(format!(
                            "segment directory escapes ledger/events: '{}'",
                            seg_dir.display()
                        )));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if synced_row.is_some() {
                        self.sync_events_in_tx(tx)?;
                        return Ok(());
                    }
                    continue;
                }
                Err(e) => return Err(ErpError::Io(e)),
            }

            match fs::symlink_metadata(seg_path) {
                Ok(_) => {
                    ensure_file_no_symlink_confined(seg_path, &self.events_dir, false)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if synced_row.is_some() {
                        self.sync_events_in_tx(tx)?;
                        return Ok(());
                    }
                    continue;
                }
                Err(e) => return Err(ErpError::Io(e)),
            }

            let raw_bytes = fs::read(seg_path)?;
            let raw_len = raw_bytes.len() as u64;
            let raw_hash = format!("{:x}", Sha256::digest(&raw_bytes));
            let properly_terminated = raw_bytes.is_empty() || raw_bytes.ends_with(b"\n");
            let exactly_unchanged = properly_terminated
                && synced_row
                    .as_ref()
                    .map(|(ol, oh)| *ol == raw_len && oh == &raw_hash)
                    .unwrap_or(false);

            if !exactly_unchanged {
                let (existing_evs, clean, _truncated) = parse_jsonl_segment_with_tail_recovery(
                    seg_path,
                    &self.events_dir,
                    rel,
                    &raw_bytes,
                )?;
                let clean_len = clean.len() as u64;
                let clean_hash = format!("{:x}", Sha256::digest(&clean));
                if let Some((old_len, old_hash)) = synced_row.as_ref() {
                    let rewritten = if clean_len < *old_len {
                        true
                    } else if clean_len == *old_len {
                        &clean_hash != old_hash
                    } else {
                        let prefix_hash =
                            format!("{:x}", Sha256::digest(&clean[..*old_len as usize]));
                        &prefix_hash != old_hash
                    };
                    if rewritten {
                        self.sync_events_in_tx(tx)?;
                        return Ok(());
                    }
                }
                existing_evs_all.extend(existing_evs);
                synced_meta.push((rel.clone(), clean_len, clean_hash));
            }
        }

        existing_evs_all.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.cmp(&b.id)));
        for existing_ev in &existing_evs_all {
            let _ = insert_event_row(tx, existing_ev)?;
        }
        for (rel, len, hash) in synced_meta {
            tx.execute(
                "INSERT OR REPLACE INTO segment_sync(rel_path, byte_len, sha256, synced_at) VALUES (?1, ?2, ?3, ?4)",
                params![rel, len as i64, hash, Utc::now().to_rfc3339()],
            )?;
        }

        Ok(())
    }

    /// Scans all `ledger/events/**/*.jsonl` segments and `ledger/checkpoints/*.json`, rebuilding
    /// or incrementally catching up SQLite whenever Git checkout/pull changed any segment.
    pub fn sync_index_from_disk(&self) -> ErpResult<usize> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        // Acquire the cross-process SQLite IMMEDIATE write lock before scanning, reading,
        // or repairing any JSONL segment so concurrent writers in append_locked cannot race.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        self.verify_store_dirs()?;
        self.recover_pending_close()?;

        let loaded = self.sync_events_in_tx(&tx)?;
        self.sync_checkpoints_in_tx(&tx)?;

        tx.commit()?;
        Ok(loaded)
    }

    fn append_locked(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        validate_store_events(events)?;
        let has_journal_events = events.iter().any(|ev| journal_event_period(ev).is_some());
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        self.verify_store_dirs()?;
        let recovered = self.recover_pending_close()?;

        if recovered || !expected.is_empty() || has_journal_events {
            self.sync_events_in_tx(&tx)?;
            if recovered {
                self.sync_checkpoints_in_tx(&tx)?;
            }
            if !expected.is_empty() {
                check_sqlite_versions(&tx, expected)?;
            }
        } else {
            self.sync_target_segments_in_tx(&tx, events)?;
        }

        if events.is_empty() {
            tx.commit()?;
            return Ok(vec![]);
        }

        let mut appended = Vec::with_capacity(events.len());
        let mut segment_buffers: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();

        for ev in events {
            if let Some(period) = journal_event_period(ev) {
                let exists = tx
                    .prepare_cached("SELECT 1 FROM events WHERE id = ?1 LIMIT 1")?
                    .query_row(params![ev.id.to_string()], |_| Ok(()))
                    .optional()?
                    .is_some();
                if !exists {
                    check_open_period_for_sqlite(&tx, &ev.company, period)?;
                }
            }
            let Some(seq) = insert_event_row(&tx, ev)? else {
                continue;
            };
            let bucket = ev.period_bucket();
            let writer = Self::sanitize_writer(&ev.writer_id);
            let seg_dir = ensure_no_symlink_dir(&self.events_dir, &[&bucket])?;
            let seg_path = seg_dir.join(format!("{writer}.jsonl"));
            ensure_file_no_symlink_confined(&seg_path, &self.events_dir, true)?;

            let mut stored = ev.clone();
            stored.seq = None; // Git JSONL never embeds local SQLite autoincrement seq
            let buf = segment_buffers.entry(seg_path).or_default();
            serde_json::to_writer(&mut *buf, &stored)?;
            buf.push(b'\n');

            let mut ret = ev.clone();
            ret.seq = Some(seq);
            appended.push(ret);
        }

        let mut written_segments: Vec<(PathBuf, u64)> = Vec::with_capacity(segment_buffers.len());
        let write_result: ErpResult<()> = (|| {
            for (seg_path, buf) in &segment_buffers {
                ensure_file_no_symlink_confined(seg_path, &self.events_dir, true)?;
                let rel = seg_path
                    .strip_prefix(&self.events_dir)
                    .unwrap_or(seg_path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let prev_len = fs::metadata(seg_path).map(|m| m.len()).unwrap_or(0);
                let mut file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(seg_path)?;
                written_segments.push((seg_path.clone(), prev_len));
                file.write_all(buf)?;
                file.sync_data()?;

                let bytes = fs::read(seg_path)?;
                let hash = format!("{:x}", Sha256::digest(&bytes));
                tx.execute(
                    "INSERT OR REPLACE INTO segment_sync(rel_path, byte_len, sha256, synced_at) VALUES (?1, ?2, ?3, ?4)",
                    params![rel, bytes.len() as i64, hash, Utc::now().to_rfc3339()],
                )?;
            }
            Ok(())
        })();

        if let Err(err) = write_result {
            rollback_segment_lengths(&written_segments);
            return Err(err);
        }

        if let Err(err) = tx.commit() {
            rollback_segment_lengths(&written_segments);
            return Err(ErpError::Storage(err.to_string()));
        }
        Ok(appended)
    }

    fn write_close(
        &self,
        event: EventEnvelope,
        cp: &Checkpoint,
        after_event_append: impl FnOnce() -> ErpResult<()>,
    ) -> ErpResult<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        self.verify_store_dirs()?;
        if self.recover_pending_close()? {
            self.sync_checkpoints_in_tx(&tx)?;
        }
        self.sync_events_in_tx(&tx)?;

        let previous: u64 = tx.query_row(
            "SELECT COUNT(*) FROM events WHERE company = ?1",
            params![event.company.as_str()],
            |r| r.get(0),
        )?;
        cp.validate_close(&event, previous)?;

        let safe_company = Self::sanitize_checkpoint_company(cp.company.as_str())?;
        let cp_filename = format!("{}-{}.checkpoint.json", safe_company, cp.period.key());
        let cp_path = self.checkpoints_dir.join(&cp_filename);
        ensure_file_no_symlink_confined(&cp_path, &self.checkpoints_dir, true)?;
        let cp_tmp_path = self
            .checkpoints_dir
            .join(format!(".{cp_filename}.{}.tmp", uuid::Uuid::new_v4()));
        if cp_path.parent() != Some(self.checkpoints_dir.as_path())
            || cp_tmp_path.parent() != Some(self.checkpoints_dir.as_path())
        {
            return Err(ErpError::Validation(format!(
                "checkpoint path escapes checkpoints directory for company '{}'",
                cp.company
            )));
        }

        let bucket = event.period_bucket();
        let writer = Self::sanitize_writer(&event.writer_id);
        let seg_dir = ensure_no_symlink_dir(&self.events_dir, &[&bucket])?;
        let seg_path = seg_dir.join(format!("{writer}.jsonl"));
        ensure_file_no_symlink_confined(&seg_path, &self.events_dir, true)?;
        let seg_rel = format!("{bucket}/{writer}.jsonl");

        if insert_event_row(&tx, &event)?.is_none() {
            return Err(ErpError::Storage("Could not save the period close.".into()));
        }
        upsert_checkpoint(&tx, cp)?;

        let cp_pretty = serde_json::to_string_pretty(cp)?;
        let mut stored = event.clone();
        stored.seq = None;
        let mut ev_buf = Vec::new();
        serde_json::to_writer(&mut ev_buf, &stored)?;
        ev_buf.push(b'\n');

        let (seg_existed, seg_prev_len) = match fs::metadata(&seg_path) {
            Ok(meta) => (true, meta.len()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, 0),
            Err(e) => return Err(ErpError::Io(e)),
        };
        let cp_prev_contents = match fs::symlink_metadata(&cp_path) {
            Ok(_) => Some(fs::read_to_string(&cp_path)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(ErpError::Io(e)),
        };

        let undo = PendingCloseUndo {
            seg_rel: seg_rel.clone(),
            seg_prev_len,
            seg_existed,
            cp_filename,
            cp_prev_contents,
        };

        let pending_path = self.pending_close_path();
        ensure_file_no_symlink_confined(&pending_path, &self.index_dir, true)?;
        let pending_tmp = self
            .index_dir
            .join(format!(".pending_close.{}.tmp", uuid::Uuid::new_v4()));

        let stage_result: ErpResult<()> = (|| {
            let mut cf = fs::File::create(&cp_tmp_path)?;
            cf.write_all(cp_pretty.as_bytes())?;
            cf.sync_data()?;
            drop(cf);

            let undo_json = serde_json::to_string(&undo)?;
            let mut pf = fs::File::create(&pending_tmp)?;
            pf.write_all(undo_json.as_bytes())?;
            pf.sync_data()?;
            drop(pf);
            fs::rename(&pending_tmp, &pending_path)?;
            Ok(())
        })();
        if let Err(err) = stage_result {
            let _ = fs::remove_file(&cp_tmp_path);
            let _ = fs::remove_file(&pending_tmp);
            return Err(err);
        }

        let commit_disk_result: ErpResult<()> = (|| {
            let mut ef = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&seg_path)?;
            ef.write_all(&ev_buf)?;
            ef.sync_data()?;
            drop(ef);

            let bytes = fs::read(&seg_path)?;
            let hash = format!("{:x}", Sha256::digest(&bytes));
            tx.execute(
                "INSERT OR REPLACE INTO segment_sync(rel_path, byte_len, sha256, synced_at) VALUES (?1, ?2, ?3, ?4)",
                params![seg_rel, bytes.len() as i64, hash, Utc::now().to_rfc3339()],
            )?;

            after_event_append()?;

            fs::rename(&cp_tmp_path, &cp_path)?;
            Ok(())
        })();

        if let Err(err) = commit_disk_result {
            let _ = fs::remove_file(&cp_tmp_path);
            let _ = self.apply_pending_close_undo(&undo);
            let _ = fs::remove_file(&pending_path);
            return Err(err);
        }

        if let Err(err) = tx.commit() {
            let _ = self.apply_pending_close_undo(&undo);
            let _ = fs::remove_file(&pending_path);
            return Err(ErpError::Storage(err.to_string()));
        }

        fs::remove_file(&pending_path)?;
        Ok(())
    }

    fn sanitize_writer(writer_id: &str) -> String {
        let s: String = writer_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if s.is_empty() {
            "default".to_string()
        } else {
            s
        }
    }

    fn sanitize_checkpoint_company(company: &str) -> ErpResult<String> {
        let trimmed = company.trim();
        if trimmed.is_empty()
            || trimmed == "."
            || trimmed == ".."
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains('\0')
            || trimmed.contains("..")
        {
            return Err(ErpError::Validation(format!(
                "invalid company code for checkpoint filename: '{company}'"
            )));
        }
        let s: String = trimmed
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if s.is_empty() || s == "." || s == ".." {
            return Err(ErpError::Validation(format!(
                "invalid company code for checkpoint filename: '{company}'"
            )));
        }
        Ok(s)
    }
}

fn trim_ascii_whitespace(mut slice: &[u8]) -> &[u8] {
    while let Some((first, rest)) = slice.split_first() {
        if first.is_ascii_whitespace() {
            slice = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = slice.split_last() {
        if last.is_ascii_whitespace() {
            slice = rest;
        } else {
            break;
        }
    }
    slice
}

fn ensure_no_symlink_dir(canon_base: &Path, rel_parts: &[&str]) -> ErpResult<PathBuf> {
    let mut cur = canon_base.to_path_buf();
    for part in rel_parts {
        cur = cur.join(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ErpError::Validation(format!(
                        "symlink rejected in ledger store path: '{}'",
                        cur.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(ErpError::Validation(format!(
                        "expected directory in ledger store path: '{}'",
                        cur.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&cur)?;
            }
            Err(e) => return Err(ErpError::Io(e)),
        }
        let canon = fs::canonicalize(&cur)?;
        if !canon.starts_with(canon_base) {
            return Err(ErpError::Validation(format!(
                "ledger store path escapes workspace root: '{}'",
                cur.display()
            )));
        }
    }
    fs::canonicalize(&cur).map_err(ErpError::Io)
}

fn ensure_file_no_symlink_confined(
    path: &Path,
    canon_base: &Path,
    allow_missing: bool,
) -> ErpResult<()> {
    if let Ok(rel) = path.strip_prefix(canon_base) {
        let mut cur = canon_base.to_path_buf();
        for comp in rel.components() {
            match comp {
                std::path::Component::Normal(part) => {
                    cur.push(part);
                    match fs::symlink_metadata(&cur) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() {
                                return Err(ErpError::Validation(format!(
                                    "symlink rejected in ledger store path: '{}'",
                                    cur.display()
                                )));
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound && allow_missing => {}
                        Err(e) => return Err(ErpError::Io(e)),
                    }
                }
                _ => {
                    return Err(ErpError::Validation(format!(
                        "invalid relative component in ledger store path: '{}'",
                        path.display()
                    )));
                }
            }
        }
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ErpError::Validation(format!(
                    "symlink rejected in ledger store path: '{}'",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(ErpError::Validation(format!(
                    "expected regular file in ledger store path: '{}'",
                    path.display()
                )));
            }
            let canon = fs::canonicalize(path)?;
            if !canon.starts_with(canon_base) {
                return Err(ErpError::Validation(format!(
                    "file path escapes ledger store directory: '{}'",
                    path.display()
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && allow_missing => {
            if let Some(parent) = path.parent() {
                let pmeta = fs::symlink_metadata(parent)?;
                if pmeta.file_type().is_symlink() || !pmeta.is_dir() {
                    return Err(ErpError::Validation(format!(
                        "invalid or symlinked parent directory in ledger store: '{}'",
                        parent.display()
                    )));
                }
                let canon_parent = fs::canonicalize(parent)?;
                if !canon_parent.starts_with(canon_base) {
                    return Err(ErpError::Validation(format!(
                        "parent directory escapes ledger store: '{}'",
                        parent.display()
                    )));
                }
            }
        }
        Err(e) => return Err(ErpError::Io(e)),
    }
    Ok(())
}

fn parse_jsonl_segment_with_tail_recovery(
    seg_path: &Path,
    canon_events_dir: &Path,
    rel: &str,
    raw_bytes: &[u8],
) -> ErpResult<(Vec<EventEnvelope>, Vec<u8>, bool)> {
    ensure_file_no_symlink_confined(seg_path, canon_events_dir, false)?;
    let mut events = Vec::new();
    let mut pos = 0usize;
    let mut valid_end_offset = 0usize;
    let mut truncated_tail = false;

    while pos < raw_bytes.len() {
        let line_start = pos;
        let next_nl = raw_bytes[pos..].iter().position(|&b| b == b'\n');
        let (line_bytes, next_pos) = match next_nl {
            Some(rel_nl) => (&raw_bytes[pos..pos + rel_nl], pos + rel_nl + 1),
            None => (&raw_bytes[pos..], raw_bytes.len()),
        };
        pos = next_pos;

        let trimmed = trim_ascii_whitespace(line_bytes);
        if trimmed.is_empty() {
            valid_end_offset = next_pos;
            continue;
        }

        let parsed = std::str::from_utf8(trimmed)
            .map_err(|e| {
                ErpError::Validation(format!("invalid UTF-8 in JSONL segment '{rel}': {e}"))
            })
            .and_then(|s| serde_json::from_str::<EventEnvelope>(s).map_err(ErpError::Serialization));

        match parsed {
            Ok(ev) => {
                events.push(ev);
                valid_end_offset = next_pos;
            }
            Err(err) => {
                let only_ws_after = raw_bytes[pos..].iter().all(|b| b.is_ascii_whitespace());
                if only_ws_after {
                    eprintln!(
                        "[bomcad-erp-core] WARN: truncating torn trailing JSONL line in '{rel}' at byte offset {line_start}: {err}"
                    );
                    ensure_file_no_symlink_confined(seg_path, canon_events_dir, false)?;
                    let file = OpenOptions::new().write(true).open(seg_path)?;
                    file.set_len(valid_end_offset as u64)?;
                    file.sync_data()?;
                    truncated_tail = true;
                    break;
                } else {
                    return Err(err);
                }
            }
        }
    }

    let mut clean = raw_bytes[..valid_end_offset].to_vec();
    if !clean.is_empty() && !clean.ends_with(b"\n") {
        ensure_file_no_symlink_confined(seg_path, canon_events_dir, false)?;
        let mut file = OpenOptions::new().append(true).open(seg_path)?;
        file.write_all(b"\n")?;
        file.sync_data()?;
        clean.push(b'\n');
    }

    Ok((events, clean, truncated_tail))
}

fn rollback_segment_lengths(written_segments: &[(PathBuf, u64)]) {
    for (seg_path, prev_len) in written_segments {
        if fs::symlink_metadata(seg_path)
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
        {
            if let Ok(file) = OpenOptions::new().write(true).open(seg_path) {
                let _ = file.set_len(*prev_len);
                let _ = file.sync_data();
            }
        }
    }
}

fn collect_jsonl_files(
    dir: &Path,
    canon_events_dir: &Path,
    out: &mut Vec<PathBuf>,
) -> ErpResult<()> {
    let dir_meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(ErpError::Io(e)),
    };
    if dir_meta.file_type().is_symlink() {
        return Err(ErpError::Validation(format!(
            "symlink rejected inside ledger/events: '{}'",
            dir.display()
        )));
    }
    if !dir_meta.is_dir() {
        return Err(ErpError::Validation(format!(
            "expected directory inside ledger/events: '{}'",
            dir.display()
        )));
    }
    let canon_dir = fs::canonicalize(dir)?;
    if !canon_dir.starts_with(canon_events_dir) {
        return Err(ErpError::Validation(format!(
            "directory escapes ledger/events: '{}'",
            dir.display()
        )));
    }
    for entry in fs::read_dir(&canon_dir)? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(ErpError::Validation(format!(
                "symlink rejected inside ledger/events: '{}'",
                path.display()
            )));
        }
        let canon = fs::canonicalize(&path)?;
        if !canon.starts_with(canon_events_dir) {
            return Err(ErpError::Validation(format!(
                "path escapes ledger/events: '{}'",
                path.display()
            )));
        }
        if meta.is_dir() {
            collect_jsonl_files(&canon, canon_events_dir, out)?;
        } else if meta.is_file() && canon.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(canon);
        }
    }
    Ok(())
}

fn upsert_checkpoint(tx: &Connection, cp: &Checkpoint) -> ErpResult<()> {
    tx.execute(
        r#"
        INSERT OR REPLACE INTO checkpoints(
            company, period_year, period_num, cutoff_event_id, cutoff_occurred_at,
            event_count, state_hash, state_json, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
        "#,
        params![
            cp.company.as_str(),
            cp.period.year,
            cp.period.period,
            cp.cutoff_event_id.to_string(),
            cp.cutoff_occurred_at.to_rfc3339(),
            cp.event_count as i64,
            cp.state_hash,
            serde_json::to_string(&cp.state_json)?,
            cp.created_at.to_rfc3339(),
        ],
    )?;
    Ok(())
}

impl EventStore for JsonlSqliteStore {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        if events.is_empty() {
            return Ok(vec![]);
        }
        self.append_locked(&[], events)
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        self.append_expected_all(&[(aggregate_type, aggregate_id, expected_version)], events)
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        self.append_locked(expected, events)
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        query_sqlite(&conn, filter, &self.upcasters)
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT seq, id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
             writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
             git_commit, event_type, payload_json FROM events WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map(params![id.to_string()], row_to_event)?;
        match rows.next() {
            Some(r) => Ok(Some(self.upcasters.upcast(r?)?)),
            None => Ok(None),
        }
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let max: Option<i64> =
            conn.query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
        Ok(max.unwrap_or(0) as u64)
    }

    fn commit_close(&self, event: EventEnvelope, cp: &Checkpoint) -> ErpResult<()> {
        self.write_close(event, cp, || Ok(()))
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        self.verify_store_dirs()?;
        let safe_company = Self::sanitize_checkpoint_company(cp.company.as_str())?;
        let filename = format!("{}-{}.checkpoint.json", safe_company, cp.period.key());
        let path = self.checkpoints_dir.join(&filename);
        ensure_file_no_symlink_confined(&path, &self.checkpoints_dir, true)?;
        let tmp_path = self
            .checkpoints_dir
            .join(format!(".{filename}.{}.tmp", uuid::Uuid::new_v4()));
        if path.parent() != Some(self.checkpoints_dir.as_path())
            || tmp_path.parent() != Some(self.checkpoints_dir.as_path())
        {
            return Err(ErpError::Validation(format!(
                "checkpoint path escapes checkpoints directory for company '{}'",
                cp.company
            )));
        }
        let pretty = serde_json::to_string_pretty(cp)?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if self.recover_pending_close()? {
            self.sync_events_in_tx(&tx)?;
            self.sync_checkpoints_in_tx(&tx)?;
        }
        let write_result: ErpResult<()> = (|| {
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(pretty.as_bytes())?;
            f.sync_data()?;
            drop(f);
            fs::rename(&tmp_path, &path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        upsert_checkpoint(&tx, cp)?;
        tx.commit()?;
        Ok(())
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        load_latest_checkpoint(&conn, company)
    }
}

fn row_to_checkpoint(
    row: (String, i32, u8, String, String, i64, String, String, String),
) -> ErpResult<Checkpoint> {
    let (co, yr, per, cid, cocc, cnt, hash, sjson, cat) = row;
    Ok(Checkpoint {
        company: CompanyCode(co),
        period: crate::calendar::FiscalPeriod::new(yr, per)?,
        cutoff_event_id: EventId(
            uuid::Uuid::parse_str(&cid).map_err(|e| ErpError::Storage(e.to_string()))?,
        ),
        cutoff_occurred_at: DateTime::parse_from_rfc3339(&cocc)
            .map_err(|e| ErpError::Storage(e.to_string()))?
            .with_timezone(&Utc),
        event_count: cnt as u64,
        state_hash: hash,
        state_json: serde_json::from_str(&sjson)?,
        created_at: DateTime::parse_from_rfc3339(&cat)
            .map_err(|e| ErpError::Storage(e.to_string()))?
            .with_timezone(&Utc),
    })
}

fn load_latest_checkpoint(
    conn: &Connection,
    company: &CompanyCode,
) -> ErpResult<Option<Checkpoint>> {
    let mut stmt = conn.prepare(
        "SELECT company, period_year, period_num, cutoff_event_id, cutoff_occurred_at, \
         event_count, state_hash, state_json, created_at FROM checkpoints \
         WHERE company = ?1 ORDER BY period_year DESC, period_num DESC LIMIT 1",
    )?;
    let mut rows = stmt.query_map(params![company.as_str()], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i32>(1)?,
            r.get::<_, u8>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    let Some(row) = rows.next() else {
        return Ok(None);
    };
    Ok(Some(row_to_checkpoint(row?)?))
}

#[cfg(test)]
mod close_atomicity_tests {
    use super::*;
    use crate::calendar::FiscalPeriod;
    use serde_json::json;

    fn close_pair(company: &str, period: FiscalPeriod, event_count: u64) -> (EventEnvelope, Checkpoint) {
        let ev = EventEnvelope::new(
            company,
            None,
            "controller",
            "local",
            "fiscal_period",
            period.key(),
            "period.closed",
            json!({ "year": period.year, "period": period.period }),
        );
        let cp = Checkpoint::new(
            CompanyCode::from(company),
            period,
            ev.id,
            ev.occurred_at,
            event_count,
            json!({ "closed": period.key() }),
        );
        (ev, cp)
    }

    fn balanced_seed_event() -> EventEnvelope {
        let entry = crate::JournalEntry {
            id: "JE-1".into(),
            company: CompanyCode::from("US01"),
            posting_date: chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            document_date: chrono::NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
            period: FiscalPeriod::new(2026, 3).unwrap(),
            reference: "SEED-1".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                crate::JournalLine::debit(
                    crate::accounts::CASH,
                    rust_decimal::Decimal::from(100),
                    crate::Currency::USD,
                    "seed debit",
                ),
                crate::JournalLine::credit(
                    crate::accounts::PRODUCT_REVENUE,
                    rust_decimal::Decimal::from(100),
                    crate::Currency::USD,
                    "seed credit",
                ),
            ],
            posted_by: "clerk".into(),
        };
        EventEnvelope::new(
            "US01",
            None,
            "clerk",
            "local",
            "journal",
            "JE-1",
            "journal.posted",
            serde_json::to_value(&entry).unwrap(),
        )
    }

    #[test]
    fn interrupted_close_after_event_append_leaves_neither_half() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonlSqliteStore::open(dir.path()).unwrap();
        let seed = balanced_seed_event();
        store.append(&[seed]).unwrap();

        let (ev, cp) = close_pair("US01", FiscalPeriod::new(2026, 3).unwrap(), 2);
        let err = store
            .write_close(ev.clone(), &cp, || {
                Err(ErpError::Storage("simulated crash before checkpoint rename".into()))
            })
            .unwrap_err();
        assert!(err.to_string().contains("simulated crash"), "{err}");

        drop(store);
        let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
        assert_eq!(reopened.export_snapshot().unwrap().len(), 1);
        assert!(reopened.get(ev.id).unwrap().is_none());
        assert!(reopened.latest_checkpoint(&CompanyCode::from("US01")).unwrap().is_none());

        reopened.commit_close(ev.clone(), &cp).unwrap();
        drop(reopened);
        let after = JsonlSqliteStore::open(dir.path()).unwrap();
        assert_eq!(after.export_snapshot().unwrap().len(), 2);
        assert!(after.get(ev.id).unwrap().is_some());
        assert_eq!(after.latest_checkpoint(&CompanyCode::from("US01")).unwrap(), Some(cp));
    }

    #[test]
    fn reopen_rolls_back_pending_close_left_by_hard_crash() {
        for include_checkpoint in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = JsonlSqliteStore::open(dir.path()).unwrap();
            let seed = balanced_seed_event();
            store.append(&[seed]).unwrap();
            let seg_rel = format!("{}/local.jsonl", Utc::now().format("%Y-%m"));
            let seg_path = store.events_dir.join(&seg_rel);
            let prev_len = fs::metadata(&seg_path).unwrap().len();

            let (ev, cp) = close_pair("US01", FiscalPeriod::new(2026, 4).unwrap(), 2);
            let cp_filename = format!("US01-{}.checkpoint.json", cp.period.key());
            let undo = PendingCloseUndo {
                seg_rel: seg_rel.clone(),
                seg_prev_len: prev_len,
                seg_existed: true,
                cp_filename: cp_filename.clone(),
                cp_prev_contents: None,
            };
            fs::write(store.pending_close_path(), serde_json::to_string(&undo).unwrap()).unwrap();

            let mut stored = ev.clone();
            stored.seq = None;
            let mut f = OpenOptions::new().append(true).open(&seg_path).unwrap();
            serde_json::to_writer(&mut f, &stored).unwrap();
            f.write_all(b"\n").unwrap();
            if include_checkpoint {
                fs::write(
                    store.checkpoints_dir.join(&cp_filename),
                    serde_json::to_string_pretty(&cp).unwrap(),
                )
                .unwrap();
            }
            drop(store);

            let reopened = JsonlSqliteStore::open(dir.path()).unwrap();
            assert!(!reopened.pending_close_path().exists());
            assert_eq!(reopened.export_snapshot().unwrap().len(), 1);
            assert!(reopened.get(ev.id).unwrap().is_none());
            assert!(reopened.latest_checkpoint(&CompanyCode::from("US01")).unwrap().is_none());
            assert!(!reopened.checkpoints_dir.join(&cp_filename).exists());
        }
    }
}
