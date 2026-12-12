use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{ErpError, ErpResult};
use crate::event::{Checkpoint, EventEnvelope, EventId, UpcasterRegistry};
use crate::org::{CompanyCode, PlantId};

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

/// Pluggable append-only event store shared by Tier 1 (Git JSONL+SQLite) and Tier 2–4 (Server).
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

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>>;
    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>>;
    fn latest_seq(&self) -> ErpResult<u64>;
    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()>;
    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>>;

    /// Full ordered read-only snapshot for branchable what-if simulations and solo -> server graduation.
    fn export_snapshot(&self) -> ErpResult<Vec<EventEnvelope>> {
        self.query(&EventFilter::default())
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

impl InMemoryEventStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forks a read-only snapshot of any `EventStore` into an isolated mutable what-if branch.
    pub fn fork_from(source: &dyn EventStore) -> ErpResult<Self> {
        let snap = source.export_snapshot()?;
        let store = Self::new();
        store.append(&snap)?;
        Ok(store)
    }
}

impl EventStore for InMemoryEventStore {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        let mut g = self
            .inner
            .write()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            if g.seen.contains(&ev.id) {
                continue;
            }
            let mut e = ev.clone();
            let seq = (g.events.len() as u64) + 1;
            e.seq = Some(seq);
            g.seen.insert(e.id);
            g.events.push(e.clone());
            appended.push(e);
        }
        Ok(appended)
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let mut g = self
            .inner
            .write()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let actual = g
            .events
            .iter()
            .filter(|e| e.aggregate_type == aggregate_type && e.aggregate_id == aggregate_id)
            .count() as u64;
        if actual != expected_version {
            return Err(ErpError::ConcurrencyConflict {
                aggregate: format!("{aggregate_type}:{aggregate_id}"),
                expected: expected_version,
                actual,
            });
        }
        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            if g.seen.contains(&ev.id) {
                continue;
            }
            let mut e = ev.clone();
            let seq = (g.events.len() as u64) + 1;
            e.seq = Some(seq);
            g.seen.insert(e.id);
            g.events.push(e.clone());
            appended.push(e);
        }
        Ok(appended)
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
// Shared SQLite Schema for Index & ACID Server Store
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

fn insert_event_row(tx: &rusqlite::Transaction<'_>, ev: &EventEnvelope) -> ErpResult<Option<u64>> {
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
    events_dir: PathBuf,
    checkpoints_dir: PathBuf,
    conn: Mutex<Connection>,
    upcasters: UpcasterRegistry,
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
        let events_dir = root.join("ledger").join("events");
        let checkpoints_dir = root.join("ledger").join("checkpoints");
        let index_dir = root.join(".bomcad");
        fs::create_dir_all(&events_dir)?;
        fs::create_dir_all(&checkpoints_dir)?;
        fs::create_dir_all(&index_dir)?;

        let db_path = index_dir.join("ledger.sqlite");
        let conn = Connection::open(db_path)?;
        conn.execute_batch(SQLITE_SCHEMA)?;

        let store = Self {
            root,
            events_dir,
            checkpoints_dir,
            conn: Mutex::new(conn),
            upcasters,
        };
        store.sync_index_from_disk()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Scans all `ledger/events/**/*.jsonl` segments and `ledger/checkpoints/*.json`, rebuilding
    /// or incrementally catching up SQLite whenever Git checkout/pull changed any segment.
    pub fn sync_index_from_disk(&self) -> ErpResult<usize> {
        let mut segments = Vec::new();
        collect_jsonl_files(&self.events_dir, &mut segments)?;
        segments.sort();

        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;

        // Check if any previously indexed file was removed or rewritten (e.g. git checkout).
        let mut existing_map: std::collections::BTreeMap<String, (u64, String)> =
            std::collections::BTreeMap::new();
        {
            let mut stmt = conn.prepare("SELECT rel_path, byte_len, sha256 FROM segment_sync")?;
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
        let mut needs_full_rebuild = false;
        let mut disk_paths = BTreeSet::new();
        for seg in &segments {
            let rel = seg
                .strip_prefix(&self.events_dir)
                .unwrap_or(seg)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(seg)?;
            let len = bytes.len() as u64;
            let hash = format!("{:x}", Sha256::digest(&bytes));
            disk_paths.insert(rel.clone());
            if let Some((old_len, old_hash)) = existing_map.get(&rel) {
                if len < *old_len || (len == *old_len && &hash != old_hash) {
                    needs_full_rebuild = true;
                }
            }
            disk_meta.push((seg.clone(), rel, len, hash));
        }
        for old_path in existing_map.keys() {
            if !disk_paths.contains(old_path) {
                needs_full_rebuild = true;
            }
        }

        let tx = conn.transaction()?;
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
            let file = fs::File::open(seg_path)?;
            for line in BufReader::new(file).lines() {
                let line = line?;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let ev: EventEnvelope = serde_json::from_str(trimmed)?;
                all_new_events.push(ev);
            }
            tx.execute(
                "INSERT OR REPLACE INTO segment_sync(rel_path, byte_len, sha256, synced_at) VALUES (?1, ?2, ?3, ?4)",
                params![rel, *len as i64, hash, Utc::now().to_rfc3339()],
            )?;
        }

        // Causal deterministic order across offline writer shards before SQLite insert.
        all_new_events.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.cmp(&b.id)));
        for ev in &all_new_events {
            if insert_event_row(&tx, ev)?.is_some() {
                loaded += 1;
            }
        }

        // Sync checkpoints from disk as well.
        if self.checkpoints_dir.exists() {
            for entry in fs::read_dir(&self.checkpoints_dir)? {
                let path = entry?.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    let raw = fs::read_to_string(&path)?;
                    let cp: Checkpoint = serde_json::from_str(&raw)?;
                    upsert_checkpoint(&tx, &cp)?;
                }
            }
        }

        tx.commit()?;
        Ok(loaded)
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
}

fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) -> ErpResult<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_jsonl_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
    Ok(())
}

fn upsert_checkpoint(tx: &rusqlite::Transaction<'_>, cp: &Checkpoint) -> ErpResult<()> {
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
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction()?;
        let mut appended = Vec::new();
        let mut touched_segments: BTreeSet<PathBuf> = BTreeSet::new();

        for ev in events {
            let Some(seq) = insert_event_row(&tx, ev)? else {
                continue;
            };
            let bucket = ev.period_bucket();
            let writer = Self::sanitize_writer(&ev.writer_id);
            let seg_dir = self.events_dir.join(&bucket);
            fs::create_dir_all(&seg_dir)?;
            let seg_path = seg_dir.join(format!("{writer}.jsonl"));
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&seg_path)?;
            let mut stored = ev.clone();
            stored.seq = None; // Git JSONL never embeds local SQLite autoincrement seq
            serde_json::to_writer(&mut file, &stored)?;
            file.write_all(b"\n")?;
            file.flush()?;
            touched_segments.insert(seg_path);

            let mut ret = ev.clone();
            ret.seq = Some(seq);
            appended.push(ret);
        }

        for seg_path in touched_segments {
            let rel = seg_path
                .strip_prefix(&self.events_dir)
                .unwrap_or(&seg_path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&seg_path)?;
            let hash = format!("{:x}", Sha256::digest(&bytes));
            tx.execute(
                "INSERT OR REPLACE INTO segment_sync(rel_path, byte_len, sha256, synced_at) VALUES (?1, ?2, ?3, ?4)",
                params![rel, bytes.len() as i64, hash, Utc::now().to_rfc3339()],
            )?;
        }

        tx.commit()?;
        Ok(appended)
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

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        let path = self
            .checkpoints_dir
            .join(format!("{}-{}.checkpoint.json", cp.company, cp.period.key()));
        let pretty = serde_json::to_string_pretty(cp)?;
        fs::write(path, pretty)?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction()?;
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

impl JsonlSqliteStore {
    /// Exports all persisted period-close checkpoints ordered by `(company, period)`.
    pub fn export_checkpoints(&self) -> ErpResult<Vec<Checkpoint>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        load_all_checkpoints(&conn)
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

fn load_all_checkpoints(conn: &Connection) -> ErpResult<Vec<Checkpoint>> {
    let mut stmt = conn.prepare(
        "SELECT company, period_year, period_num, cutoff_event_id, cutoff_occurred_at, \
         event_count, state_hash, state_json, created_at FROM checkpoints \
         ORDER BY company ASC, period_year ASC, period_num ASC",
    )?;
    let rows = stmt.query_map([], |r| {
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
    let mut out = Vec::new();
    for r in rows {
        out.push(row_to_checkpoint(r?)?);
    }
    Ok(out)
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

// ============================================================================
// 3. SqliteWalServerStore (Tier 2–4 ACID Multi-User Server EventStore)
// ============================================================================

/// Multi-user ACID SQLite WAL store backing `bomcad serve`.
/// Supports one-way solo -> server graduation via [`SqliteWalServerStore::graduate_from_jsonl`].
pub struct SqliteWalServerStore {
    conn: Mutex<Connection>,
    upcasters: UpcasterRegistry,
}

impl SqliteWalServerStore {
    pub fn open(db_path: impl AsRef<Path>) -> ErpResult<Self> {
        Self::open_with_upcasters(db_path, UpcasterRegistry::new())
    }

    pub fn open_in_memory() -> ErpResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SQLITE_SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
            upcasters: UpcasterRegistry::new(),
        })
    }

    pub fn open_with_upcasters(
        db_path: impl AsRef<Path>,
        upcasters: UpcasterRegistry,
    ) -> ErpResult<Self> {
        if let Some(parent) = db_path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SQLITE_SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
            upcasters,
        })
    }

    /// One-way solo -> server graduation: replays all canonical Git JSONL events and period-close
    /// checkpoints into the server DB.
    pub fn graduate_from_jsonl(&self, source: &JsonlSqliteStore) -> ErpResult<usize> {
        let events = source.export_snapshot()?;
        let appended = self.append(&events)?;
        let checkpoints = source.export_checkpoints()?;
        for cp in &checkpoints {
            self.save_checkpoint(cp)?;
        }
        Ok(appended.len())
    }
}

impl EventStore for SqliteWalServerStore {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        if events.is_empty() {
            return Ok(vec![]);
        }
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            if let Some(seq) = insert_event_row(&tx, ev)? {
                let mut ret = ev.clone();
                ret.seq = Some(seq);
                appended.push(ret);
            }
        }
        tx.commit()?;
        Ok(appended)
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let actual: i64 = tx.query_row(
            "SELECT COUNT(*) FROM events WHERE aggregate_type = ?1 AND aggregate_id = ?2",
            params![aggregate_type, aggregate_id],
            |r| r.get(0),
        )?;
        if actual as u64 != expected_version {
            return Err(ErpError::ConcurrencyConflict {
                aggregate: format!("{aggregate_type}:{aggregate_id}"),
                expected: expected_version,
                actual: actual as u64,
            });
        }
        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            if let Some(seq) = insert_event_row(&tx, ev)? {
                let mut ret = ev.clone();
                ret.seq = Some(seq);
                appended.push(ret);
            }
        }
        tx.commit()?;
        Ok(appended)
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

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| ErpError::Storage(e.to_string()))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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

// ============================================================================
// 4. PostgresEventStoreSpec (Tier 3–4 Enterprise Multi-Plant Postgres DDL & SQL)
// ============================================================================

/// Production PostgreSQL DDL migrations and parameterized SQL specification matching `EventStore`.
pub struct PostgresEventStoreSpec;

impl PostgresEventStoreSpec {
    pub const MIGRATION_V1: &'static str = r#"
CREATE TABLE IF NOT EXISTS erp_events (
    seq            BIGSERIAL    PRIMARY KEY,
    id             UUID         NOT NULL UNIQUE,
    schema_version INTEGER      NOT NULL,
    occurred_at    TIMESTAMPTZ  NOT NULL,
    recorded_at    TIMESTAMPTZ  NOT NULL DEFAULT NOW(),
    company        TEXT         NOT NULL,
    plant          TEXT,
    actor_id       TEXT         NOT NULL,
    writer_id      TEXT         NOT NULL,
    aggregate_type TEXT         NOT NULL,
    aggregate_id   TEXT         NOT NULL,
    correlation_id TEXT,
    causation_id   UUID,
    reverses       UUID         REFERENCES erp_events(id),
    git_commit     TEXT,
    event_type     TEXT         NOT NULL,
    payload        JSONB        NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_erp_events_company_agg
    ON erp_events (company, aggregate_type, aggregate_id, seq);
CREATE INDEX IF NOT EXISTS idx_erp_events_type_time
    ON erp_events (event_type, occurred_at);
CREATE INDEX IF NOT EXISTS idx_erp_events_reverses
    ON erp_events (reverses) WHERE reverses IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_erp_events_payload_gin
    ON erp_events USING GIN (payload);

CREATE TABLE IF NOT EXISTS erp_checkpoints (
    id                 BIGSERIAL   PRIMARY KEY,
    company            TEXT        NOT NULL,
    period_year        INTEGER     NOT NULL,
    period_num         SMALLINT    NOT NULL CHECK (period_num BETWEEN 1 AND 13),
    cutoff_event_id    UUID        NOT NULL REFERENCES erp_events(id),
    cutoff_occurred_at TIMESTAMPTZ NOT NULL,
    event_count        BIGINT      NOT NULL,
    state_hash         TEXT        NOT NULL,
    state_json         JSONB       NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (company, period_year, period_num)
);

CREATE TABLE IF NOT EXISTS erp_rbac_actors (
    id                TEXT        PRIMARY KEY,
    display_name      TEXT        NOT NULL,
    roles             JSONB       NOT NULL,
    allowed_companies JSONB       NOT NULL DEFAULT '[]'::jsonb,
    allowed_plants    JSONB       NOT NULL DEFAULT '[]'::jsonb,
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
"#;

    /// Builds a deterministic parameterized PostgreSQL SELECT query (`$1`, `$2`, ...) for [`EventFilter`].
    pub fn build_query_sql(filter: &EventFilter) -> (String, Vec<String>) {
        let mut sql = String::from(
            "SELECT seq, id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
             writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
             git_commit, event_type, payload FROM erp_events WHERE 1=1",
        );
        let mut params = Vec::new();
        let mut push = |col: &str, op: &str, val: String| {
            params.push(val);
            sql.push_str(&format!(" AND {col} {op} ${}", params.len()));
        };
        if let Some(c) = &filter.company {
            push("company", "=", c.0.clone());
        }
        if let Some(p) = &filter.plant {
            push("plant", "=", p.0.clone());
        }
        if let Some(at) = &filter.aggregate_type {
            push("aggregate_type", "=", at.clone());
        }
        if let Some(aid) = &filter.aggregate_id {
            push("aggregate_id", "=", aid.clone());
        }
        if let Some(et) = &filter.event_type {
            push("event_type", "=", et.clone());
        }
        if let Some(s) = filter.since_seq {
            push("seq", ">", s.to_string());
        }
        if let Some(t) = filter.from_time {
            push("occurred_at", ">=", t.to_rfc3339());
        }
        if let Some(t) = filter.to_time {
            push("occurred_at", "<=", t.to_rfc3339());
        }
        sql.push_str(" ORDER BY occurred_at ASC, id ASC, seq ASC");
        if let Some(lim) = filter.limit {
            sql.push_str(&format!(" LIMIT {lim}"));
        }
        (sql, params)
    }
}
