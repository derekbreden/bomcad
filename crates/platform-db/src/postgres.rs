//! Real asynchronous PostgreSQL adapter (`#[cfg(feature = "postgres")]`) backed by
//! `deadpool-postgres` and `tokio-postgres` with matching canonical DDL, atomic in-transaction
//! CQRS materialized projections, and a synchronous [`EventStore`] bridge.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use rust_decimal::Decimal;
use serde_json::Value;
use tokio_postgres::types::ToSql;
use tokio_postgres::{NoTls, Row, Transaction};
use uuid::Uuid;

use bomcad_erp_core::{
    Checkpoint, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
    FiscalPeriod, PlantId, UpcasterRegistry,
};

use crate::migrations::LATEST_SCHEMA_VERSION;
use crate::projections::{
    BankLineProjection, DocumentProjection, PlannedOrderProjection, PmOutageProjection,
    ProposalProjection, TenantHealthStats, add_decimal_str, extract_bank_line_projection,
    extract_company_profile_update, extract_document_projections, extract_gl_projection,
    extract_planned_order_projection, extract_pm_outage_projection, extract_proposal_projection,
    extract_stock_deltas, format_decimal, merge_json_payload, sub_decimal_str,
};

/// PostgreSQL Migration v1 DDL matching the canonical SQLite WAL schema and all CQRS projection tables.
pub const POSTGRES_MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS _schema_migrations (
    version    INTEGER     PRIMARY KEY,
    name       TEXT        NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS events (
    seq            BIGSERIAL   PRIMARY KEY,
    event_id       UUID        NOT NULL UNIQUE,
    schema_version INTEGER     NOT NULL,
    occurred_at    TIMESTAMPTZ NOT NULL,
    recorded_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    company        TEXT        NOT NULL,
    plant          TEXT,
    actor_id       TEXT        NOT NULL,
    writer_id      TEXT        NOT NULL,
    aggregate_type TEXT        NOT NULL,
    aggregate_id   TEXT        NOT NULL,
    correlation_id TEXT,
    causation_id   UUID,
    reverses       UUID,
    git_commit     TEXT,
    event_type     TEXT        NOT NULL,
    payload_json   JSONB       NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_company_seq
    ON events (company, seq);
CREATE INDEX IF NOT EXISTS idx_events_agg_seq
    ON events (aggregate_type, aggregate_id, seq);
CREATE INDEX IF NOT EXISTS idx_events_company_agg_seq
    ON events (company, aggregate_type, aggregate_id, seq);
CREATE INDEX IF NOT EXISTS idx_events_type_seq
    ON events (event_type, seq);
CREATE INDEX IF NOT EXISTS idx_events_occurred_at
    ON events (occurred_at);
CREATE INDEX IF NOT EXISTS idx_events_reverses
    ON events (reverses) WHERE reverses IS NOT NULL;

CREATE TABLE IF NOT EXISTS checkpoints (
    id                 BIGSERIAL   PRIMARY KEY,
    company            TEXT        NOT NULL,
    period_year        INTEGER     NOT NULL,
    period_num         SMALLINT    NOT NULL CHECK (period_num BETWEEN 1 AND 13),
    cutoff_event_id    UUID        NOT NULL,
    cutoff_occurred_at TIMESTAMPTZ NOT NULL,
    event_count        BIGINT      NOT NULL,
    state_hash         TEXT        NOT NULL,
    state_json         JSONB       NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (company, period_year, period_num)
);

CREATE TABLE IF NOT EXISTS proj_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT INTO proj_meta (key, value)
VALUES ('last_seq', '0'), ('event_count', '0'), ('companies_json', '[]')
ON CONFLICT (key) DO NOTHING;

CREATE TABLE IF NOT EXISTS proj_companies (
    company_code TEXT   PRIMARY KEY,
    legal_name   TEXT   NOT NULL,
    currency     TEXT   NOT NULL,
    profile      TEXT   NOT NULL,
    data_json    TEXT   NOT NULL,
    updated_seq  BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS proj_gl_balances (
    company               TEXT   NOT NULL,
    account_code          TEXT   NOT NULL,
    period                TEXT   NOT NULL,
    currency              TEXT   NOT NULL,
    debit_cents           BIGINT NOT NULL,
    credit_cents          BIGINT NOT NULL,
    functional_debit_str  TEXT   NOT NULL,
    functional_credit_str TEXT   NOT NULL,
    PRIMARY KEY (company, account_code, period, currency)
);

CREATE TABLE IF NOT EXISTS proj_gl_entries (
    event_id        TEXT   PRIMARY KEY,
    seq             BIGINT NOT NULL,
    company         TEXT   NOT NULL,
    posting_date    TEXT   NOT NULL,
    period          TEXT   NOT NULL,
    source_event_id TEXT,
    memo            TEXT,
    reversed_by     TEXT,
    payload_json    TEXT   NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_gl_entries_company_period
    ON proj_gl_entries (company, period, posting_date);

CREATE TABLE IF NOT EXISTS proj_stock_positions (
    key_hash    TEXT   PRIMARY KEY,
    company     TEXT   NOT NULL,
    plant       TEXT   NOT NULL,
    sloc        TEXT   NOT NULL,
    part_id     TEXT   NOT NULL,
    revision    TEXT   NOT NULL,
    lot_id      TEXT   NOT NULL,
    serial_no   TEXT   NOT NULL,
    bucket      TEXT   NOT NULL,
    wbs         TEXT   NOT NULL,
    qty_str     TEXT   NOT NULL,
    value_str   TEXT   NOT NULL,
    currency    TEXT   NOT NULL,
    updated_seq BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_stock_company_plant_part
    ON proj_stock_positions (company, plant, part_id);

CREATE TABLE IF NOT EXISTS proj_documents (
    doc_id       TEXT   PRIMARY KEY,
    doc_kind     TEXT   NOT NULL,
    company      TEXT   NOT NULL,
    party_id     TEXT,
    status       TEXT   NOT NULL,
    doc_date     TEXT,
    due_date     TEXT,
    total_str    TEXT   NOT NULL,
    balance_str  TEXT   NOT NULL,
    currency     TEXT   NOT NULL,
    payload_json TEXT   NOT NULL,
    updated_seq  BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_documents_company_kind_status
    ON proj_documents (company, doc_kind, status);

CREATE TABLE IF NOT EXISTS proj_planned_orders (
    plo_id       TEXT    PRIMARY KEY,
    company      TEXT    NOT NULL,
    plant        TEXT    NOT NULL,
    part_id      TEXT    NOT NULL,
    segment      TEXT    NOT NULL,
    kind         TEXT    NOT NULL,
    firmed       BOOLEAN NOT NULL DEFAULT FALSE,
    qty_str      TEXT    NOT NULL,
    due_date     TEXT    NOT NULL,
    start_date   TEXT    NOT NULL,
    payload_json TEXT    NOT NULL,
    updated_seq  BIGINT  NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_planned_orders_company_plant_part
    ON proj_planned_orders (company, plant, part_id);

CREATE TABLE IF NOT EXISTS proj_bank_lines (
    line_id          TEXT   PRIMARY KEY,
    company          TEXT   NOT NULL,
    account_code     TEXT   NOT NULL,
    posted_date      TEXT   NOT NULL,
    amount_str       TEXT   NOT NULL,
    status           TEXT   NOT NULL,
    fitid            TEXT,
    check_num        TEXT,
    matched_event_id TEXT,
    payload_json     TEXT   NOT NULL,
    updated_seq      BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_bank_lines_company_acct_status
    ON proj_bank_lines (company, account_code, status);

CREATE TABLE IF NOT EXISTS proj_pm_outages (
    outage_id          TEXT    PRIMARY KEY,
    company            TEXT    NOT NULL,
    plant              TEXT    NOT NULL,
    work_center_id     TEXT    NOT NULL,
    equipment_id       TEXT    NOT NULL,
    start_date         TEXT    NOT NULL,
    duration_hours_str TEXT    NOT NULL,
    active             BOOLEAN NOT NULL DEFAULT TRUE,
    payload_json       TEXT    NOT NULL,
    updated_seq        BIGINT  NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_pm_outages_company_plant_wc
    ON proj_pm_outages (company, plant, work_center_id, active);

CREATE TABLE IF NOT EXISTS proj_proposals (
    proposal_id         TEXT    PRIMARY KEY,
    company             TEXT    NOT NULL,
    area                TEXT    NOT NULL,
    kind                TEXT    NOT NULL,
    status              TEXT    NOT NULL,
    proposed_by         TEXT    NOT NULL,
    verification_passed BOOLEAN NOT NULL DEFAULT FALSE,
    payload_json        TEXT    NOT NULL,
    updated_seq         BIGINT  NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_proposals_company_status
    ON proj_proposals (company, status);

CREATE TABLE IF NOT EXISTS proj_sequences (
    seq_key  TEXT   PRIMARY KEY,
    next_val BIGINT NOT NULL
);
"#;

enum PgRuntime {
    External(tokio::runtime::Handle),
    Owned(Arc<tokio::runtime::Runtime>),
}

impl PgRuntime {
    fn handle(&self) -> &tokio::runtime::Handle {
        match self {
            Self::External(h) => h,
            Self::Owned(rt) => rt.handle(),
        }
    }
}

/// Real PostgreSQL tenant database backed by `deadpool_postgres::Pool` + `tokio_postgres`.
pub struct PostgresTenantDb {
    pool: Pool,
    max_pool_size: usize,
    runtime: PgRuntime,
    upcasters: UpcasterRegistry,
}

impl PostgresTenantDb {
    /// Connects a PostgreSQL connection pool from a standard libpq / URL DSN and runs migrations.
    pub async fn connect(dsn: &str, max_pool_size: usize) -> ErpResult<Self> {
        let size = max_pool_size.clamp(1, 128);
        let pg_config: tokio_postgres::Config = dsn
            .parse()
            .map_err(|e| ErpError::Validation(format!("invalid PostgreSQL DSN: {e}")))?;
        let mgr_cfg = ManagerConfig {
            recycling_method: RecyclingMethod::Fast,
        };
        let mgr = Manager::from_config(pg_config, NoTls, mgr_cfg);
        let pool = Pool::builder(mgr)
            .max_size(size)
            .build()
            .map_err(|e| ErpError::Storage(format!("failed to build PostgreSQL pool: {e}")))?;

        let db = Self {
            pool,
            max_pool_size: size,
            runtime: PgRuntime::External(tokio::runtime::Handle::current()),
            upcasters: UpcasterRegistry::new(),
        };
        db.run_migrations().await?;
        Ok(db)
    }

    /// Wraps an already-configured `deadpool_postgres::Pool`.
    pub fn from_pool(pool: Pool, max_pool_size: usize) -> ErpResult<Self> {
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(h) => PgRuntime::External(h),
            Err(_) => {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(|e| {
                        ErpError::Storage(format!("failed to build Postgres sync bridge runtime: {e}"))
                    })?;
                PgRuntime::Owned(Arc::new(rt))
            }
        };
        Ok(Self {
            pool,
            max_pool_size: max_pool_size.max(1),
            runtime,
            upcasters: UpcasterRegistry::new(),
        })
    }

    /// Attaches a custom [`UpcasterRegistry`] for read-time event schema upcasting.
    pub fn with_upcasters(mut self, upcasters: UpcasterRegistry) -> Self {
        self.upcasters = upcasters;
        self
    }

    /// Underlying `deadpool_postgres::Pool`.
    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    /// Runs PostgreSQL Migration v1 idempotently inside a transaction.
    pub async fn run_migrations(&self) -> ErpResult<u32> {
        let mut client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let tx = client
            .transaction()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres begin migration tx failed: {e}")))?;

        tx.batch_execute(POSTGRES_MIGRATION_V1)
            .await
            .map_err(|e| ErpError::Storage(format!("postgres migration v1 failed: {e}")))?;

        tx.execute(
            "INSERT INTO _schema_migrations (version, name) VALUES ($1, $2) ON CONFLICT (version) DO NOTHING",
            &[&(LATEST_SCHEMA_VERSION as i32), &"v1_canonical_events_and_cqrs_projections"],
        )
        .await
        .map_err(|e| ErpError::Storage(format!("postgres record migration failed: {e}")))?;

        let version: i32 = tx
            .query_one("SELECT COALESCE(MAX(version), 0) FROM _schema_migrations", &[])
            .await
            .map_err(|e| ErpError::Storage(format!("postgres read schema version failed: {e}")))?
            .get(0);

        tx.commit()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres commit migration failed: {e}")))?;
        Ok(version as u32)
    }

    /// Atomically checks optimistic concurrency versions, appends events, and updates every
    /// CQRS materialized projection table inside a single PostgreSQL transaction.
    pub async fn append_and_project(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        let mut client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let tx = client
            .transaction()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres begin tx failed: {e}")))?;

        for &(kind, id, expected_version) in expected {
            let row = tx
                .query_one(
                    "SELECT COUNT(*) FROM events WHERE aggregate_type = $1 AND aggregate_id = $2",
                    &[&kind, &id],
                )
                .await
                .map_err(|e| ErpError::Storage(format!("postgres OCC check failed: {e}")))?;
            let actual = row.get::<_, i64>(0) as u64;
            if actual != expected_version {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("{kind}:{id}"),
                    expected: expected_version,
                    actual,
                });
            }
        }

        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            let id_uuid = ev.id.as_uuid();
            let schema_v = ev.schema_version as i32;
            let plant_opt = ev.plant.as_ref().map(|p| p.as_str());
            let causation_opt = ev.causation_id.map(|u| u.as_uuid());
            let reverses_opt = ev.reverses.map(|u| u.as_uuid());
            let company_str = ev.company.as_str();

            let row_opt = tx
                .query_opt(
                    "INSERT INTO events ( \
                        event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
                        writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, \
                        reverses, git_commit, event_type, payload_json \
                     ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) \
                     ON CONFLICT (event_id) DO NOTHING \
                     RETURNING seq",
                    &[
                        &id_uuid,
                        &schema_v,
                        &ev.occurred_at,
                        &ev.recorded_at,
                        &company_str,
                        &plant_opt,
                        &ev.actor_id,
                        &ev.writer_id,
                        &ev.aggregate_type,
                        &ev.aggregate_id,
                        &ev.correlation_id,
                        &causation_opt,
                        &reverses_opt,
                        &ev.git_commit,
                        &ev.event_type,
                        &ev.payload,
                    ],
                )
                .await
                .map_err(|e| ErpError::Storage(format!("postgres event insert failed: {e}")))?;

            let Some(row) = row_opt else {
                continue;
            };
            let seq = row.get::<_, i64>(0) as u64;

            project_event_pg(&tx, ev, seq).await?;

            let mut ret = ev.clone();
            ret.seq = Some(seq);
            appended.push(ret);
        }

        tx.commit()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres commit failed: {e}")))?;
        Ok(appended)
    }

    /// Queries events asynchronously using parameterized PostgreSQL SQL.
    pub async fn query_async(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;

        let mut sql = String::from(
            "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
             writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
             git_commit, event_type, payload_json FROM events WHERE 1=1",
        );
        let mut owned: Vec<Box<dyn ToSql + Sync + Send>> = Vec::new();
        if let Some(c) = &filter.company {
            owned.push(Box::new(c.0.clone()));
            sql.push_str(&format!(" AND company = ${}", owned.len()));
        }
        if let Some(p) = &filter.plant {
            owned.push(Box::new(p.0.clone()));
            sql.push_str(&format!(" AND plant = ${}", owned.len()));
        }
        if let Some(at) = &filter.aggregate_type {
            owned.push(Box::new(at.clone()));
            sql.push_str(&format!(" AND aggregate_type = ${}", owned.len()));
        }
        if let Some(aid) = &filter.aggregate_id {
            owned.push(Box::new(aid.clone()));
            sql.push_str(&format!(" AND aggregate_id = ${}", owned.len()));
        }
        if let Some(et) = &filter.event_type {
            owned.push(Box::new(et.clone()));
            sql.push_str(&format!(" AND event_type = ${}", owned.len()));
        }
        if let Some(s) = filter.since_seq {
            owned.push(Box::new(s as i64));
            sql.push_str(&format!(" AND seq > ${}", owned.len()));
        }
        if let Some(t) = filter.from_time {
            owned.push(Box::new(t));
            sql.push_str(&format!(" AND occurred_at >= ${}", owned.len()));
        }
        if let Some(t) = filter.to_time {
            owned.push(Box::new(t));
            sql.push_str(&format!(" AND occurred_at <= ${}", owned.len()));
        }
        sql.push_str(" ORDER BY occurred_at ASC, event_id ASC, seq ASC");
        if let Some(lim) = filter.limit {
            sql.push_str(&format!(" LIMIT {lim}"));
        }

        let refs: Vec<&(dyn ToSql + Sync)> = owned
            .iter()
            .map(|b| b.as_ref() as &(dyn ToSql + Sync))
            .collect();
        let rows = client
            .query(&sql, &refs)
            .await
            .map_err(|e| ErpError::Storage(format!("postgres query events failed: {e}")))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(self.upcasters.upcast(pg_row_to_event(row))?);
        }
        Ok(out)
    }

    /// Fetches a single event by UUID asynchronously.
    pub async fn get_async(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let id_uuid = id.as_uuid();
        let row_opt = client
            .query_opt(
                "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
                 writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
                 git_commit, event_type, payload_json FROM events WHERE event_id = $1",
                &[&id_uuid],
            )
            .await
            .map_err(|e| ErpError::Storage(format!("postgres get event failed: {e}")))?;
        match row_opt {
            Some(row) => Ok(Some(self.upcasters.upcast(pg_row_to_event(&row))?)),
            None => Ok(None),
        }
    }

    /// Reads the latest sequence number in O(1) from `proj_meta`.
    pub async fn latest_seq_async(&self) -> ErpResult<u64> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        if let Some(row) = client
            .query_opt("SELECT value FROM proj_meta WHERE key = 'last_seq'", &[])
            .await
            .map_err(|e| ErpError::Storage(format!("postgres latest_seq meta failed: {e}")))?
        {
            let raw: String = row.get(0);
            if let Ok(val) = raw.parse::<u64>() {
                return Ok(val);
            }
        }
        let row = client
            .query_one("SELECT COALESCE(MAX(seq), 0) FROM events", &[])
            .await
            .map_err(|e| ErpError::Storage(format!("postgres latest_seq fallback failed: {e}")))?;
        Ok(row.get::<_, i64>(0) as u64)
    }

    /// Persists a period-close checkpoint asynchronously.
    pub async fn save_checkpoint_async(&self, cp: &Checkpoint) -> ErpResult<()> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let company = cp.company.as_str();
        let period_num = cp.period.period as i16;
        let cutoff_id = cp.cutoff_event_id.as_uuid();
        let event_count = cp.event_count as i64;
        client
            .execute(
                "INSERT INTO checkpoints ( \
                    company, period_year, period_num, cutoff_event_id, cutoff_occurred_at, \
                    event_count, state_hash, state_json, created_at \
                 ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
                 ON CONFLICT (company, period_year, period_num) DO UPDATE SET \
                    cutoff_event_id = EXCLUDED.cutoff_event_id, \
                    cutoff_occurred_at = EXCLUDED.cutoff_occurred_at, \
                    event_count = EXCLUDED.event_count, \
                    state_hash = EXCLUDED.state_hash, \
                    state_json = EXCLUDED.state_json, \
                    created_at = EXCLUDED.created_at",
                &[
                    &company,
                    &cp.period.year,
                    &period_num,
                    &cutoff_id,
                    &cp.cutoff_occurred_at,
                    &event_count,
                    &cp.state_hash,
                    &cp.state_json,
                    &cp.created_at,
                ],
            )
            .await
            .map_err(|e| ErpError::Storage(format!("postgres save checkpoint failed: {e}")))?;
        Ok(())
    }

    /// Reads the latest period-close checkpoint for `company` asynchronously.
    pub async fn latest_checkpoint_async(
        &self,
        company: &CompanyCode,
    ) -> ErpResult<Option<Checkpoint>> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let co_str = company.as_str();
        let row_opt = client
            .query_opt(
                "SELECT company, period_year, period_num, cutoff_event_id, cutoff_occurred_at, \
                 event_count, state_hash, state_json, created_at \
                 FROM checkpoints WHERE company = $1 \
                 ORDER BY period_year DESC, period_num DESC LIMIT 1",
                &[&co_str],
            )
            .await
            .map_err(|e| ErpError::Storage(format!("postgres latest checkpoint failed: {e}")))?;

        let Some(row) = row_opt else {
            return Ok(None);
        };
        let co: String = row.get(0);
        let yr: i32 = row.get(1);
        let per: i16 = row.get(2);
        let cid: Uuid = row.get(3);
        let cocc: DateTime<Utc> = row.get(4);
        let cnt: i64 = row.get(5);
        let hash: String = row.get(6);
        let state_json: Value = row.get(7);
        let created_at: DateTime<Utc> = row.get(8);

        Ok(Some(Checkpoint {
            company: CompanyCode(co),
            period: FiscalPeriod::new(yr, per as u8)?,
            cutoff_event_id: EventId(cid),
            cutoff_occurred_at: cocc,
            event_count: cnt as u64,
            state_hash: hash,
            state_json,
            created_at,
        }))
    }

    /// O(1) health statistics from PostgreSQL `proj_meta`.
    pub async fn health_stats_async(&self) -> ErpResult<TenantHealthStats> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let rows = client
            .query("SELECT key, value FROM proj_meta", &[])
            .await
            .map_err(|e| ErpError::Storage(format!("postgres proj_meta read failed: {e}")))?;
        let mut meta = BTreeMap::new();
        for row in rows {
            meta.insert(row.get::<_, String>(0), row.get::<_, String>(1));
        }

        let schema_version: i32 = client
            .query_one("SELECT COALESCE(MAX(version), 0) FROM _schema_migrations", &[])
            .await
            .map_err(|e| ErpError::Storage(format!("postgres schema_version read failed: {e}")))?
            .get(0);

        let last_seq = meta
            .get("last_seq")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let event_count = meta
            .get("event_count")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let companies: Vec<CompanyCode> = meta
            .get("companies_json")
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .map(|v| v.into_iter().map(CompanyCode).collect())
            .unwrap_or_default();

        Ok(TenantHealthStats {
            tenant_slug: meta.get("tenant_slug").cloned(),
            business_profile: meta.get("business_profile").cloned(),
            schema_version: schema_version as u32,
            last_seq,
            event_count,
            companies,
            wal_mode: true,
            reader_pool_size: self.max_pool_size,
            db_path: None,
        })
    }

    /// O(1) list of known companies from PostgreSQL `proj_meta`.
    pub async fn known_companies_async(&self) -> ErpResult<Vec<CompanyCode>> {
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        if let Some(row) = client
            .query_opt("SELECT value FROM proj_meta WHERE key = 'companies_json'", &[])
            .await
            .map_err(|e| ErpError::Storage(format!("postgres known_companies failed: {e}")))?
        {
            let raw: String = row.get(0);
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) {
                return Ok(list.into_iter().map(CompanyCode).collect());
            }
        }
        let rows = client
            .query(
                "SELECT company_code FROM proj_companies ORDER BY company_code ASC",
                &[],
            )
            .await
            .map_err(|e| ErpError::Storage(format!("postgres proj_companies failed: {e}")))?;
        Ok(rows
            .into_iter()
            .map(|r| CompanyCode(r.get::<_, String>(0)))
            .collect())
    }

    /// Atomically allocates the next monotonic sequence number for `prefix_key`.
    pub async fn next_sequence_async(&self, prefix_key: &str) -> ErpResult<u64> {
        let key = prefix_key.trim();
        if key.is_empty() {
            return Err(ErpError::Validation(
                "sequence prefix_key must not be empty".into(),
            ));
        }
        let client = self
            .pool
            .get()
            .await
            .map_err(|e| ErpError::Storage(format!("postgres pool checkout failed: {e}")))?;
        let row = client
            .query_one(
                "INSERT INTO proj_sequences (seq_key, next_val) VALUES ($1, 2) \
                 ON CONFLICT (seq_key) DO UPDATE SET next_val = proj_sequences.next_val + 1 \
                 RETURNING next_val - 1",
                &[&key],
            )
            .await
            .map_err(|e| ErpError::Storage(format!("postgres next_sequence failed: {e}")))?;
        Ok(row.get::<_, i64>(0) as u64)
    }

    fn block_on_result<T, F>(&self, fut: F) -> ErpResult<T>
    where
        F: std::future::Future<Output = ErpResult<T>>,
    {
        match tokio::runtime::Handle::try_current() {
            Ok(current) => {
                if current.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                    tokio::task::block_in_place(|| self.runtime.handle().block_on(fut))
                } else {
                    Err(ErpError::Storage(
                        "synchronous EventStore bridge on PostgresTenantDb cannot block inside a \
                         single-threaded Tokio runtime; call async methods or use a multi-threaded runtime"
                            .into(),
                    ))
                }
            }
            Err(_) => self.runtime.handle().block_on(fut),
        }
    }
}

impl EventStore for PostgresTenantDb {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        self.block_on_result(self.append_and_project(&[], events))
    }

    fn append_expected(
        &self,
        aggregate_type: &str,
        aggregate_id: &str,
        expected_version: u64,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        self.block_on_result(
            self.append_and_project(&[(aggregate_type, aggregate_id, expected_version)], events),
        )
    }

    fn append_expected_all(
        &self,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        self.block_on_result(self.append_and_project(expected, events))
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        self.block_on_result(self.query_async(filter))
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        self.block_on_result(self.get_async(id))
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        self.block_on_result(self.latest_seq_async())
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        self.block_on_result(self.save_checkpoint_async(cp))
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.block_on_result(self.latest_checkpoint_async(company))
    }
}

// ============================================================================
// Internal PostgreSQL Projection Execution
// ============================================================================

fn pg_row_to_event(row: &Row) -> EventEnvelope {
    let seq: i64 = row.get(0);
    let id: Uuid = row.get(1);
    let schema_version: i32 = row.get(2);
    let occurred_at: DateTime<Utc> = row.get(3);
    let recorded_at: DateTime<Utc> = row.get(4);
    let company: String = row.get(5);
    let plant: Option<String> = row.get(6);
    let actor_id: String = row.get(7);
    let writer_id: String = row.get(8);
    let aggregate_type: String = row.get(9);
    let aggregate_id: String = row.get(10);
    let correlation_id: Option<String> = row.get(11);
    let causation_id: Option<Uuid> = row.get(12);
    let reverses: Option<Uuid> = row.get(13);
    let git_commit: Option<String> = row.get(14);
    let event_type: String = row.get(15);
    let payload: Value = row.get(16);

    EventEnvelope {
        id: EventId(id),
        seq: Some(seq as u64),
        schema_version: schema_version as u32,
        occurred_at,
        recorded_at,
        company: CompanyCode(company),
        plant: plant.map(PlantId),
        actor_id,
        writer_id,
        aggregate_type,
        aggregate_id,
        correlation_id,
        causation_id: causation_id.map(EventId),
        reverses: reverses.map(EventId),
        git_commit,
        event_type,
        payload,
    }
}

fn pg_err(context: &str, err: tokio_postgres::Error) -> ErpError {
    ErpError::Storage(format!("postgres {context}: {err}"))
}

async fn sync_companies_json_pg(tx: &Transaction<'_>) -> ErpResult<()> {
    let rows = tx
        .query(
            "SELECT company_code FROM proj_companies ORDER BY company_code ASC",
            &[],
        )
        .await
        .map_err(|e| pg_err("list proj_companies", e))?;
    let list: Vec<String> = rows.into_iter().map(|r| r.get(0)).collect();
    let json = serde_json::to_string(&list)?;
    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('companies_json', $1) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        &[&json],
    )
    .await
    .map_err(|e| pg_err("sync companies_json", e))?;
    Ok(())
}

async fn ensure_company_tracked_pg(
    tx: &Transaction<'_>,
    company_code: &str,
    seq: u64,
) -> ErpResult<()> {
    if company_code.trim().is_empty() {
        return Ok(());
    }
    let exists = tx
        .query_opt(
            "SELECT 1 FROM proj_companies WHERE company_code = $1",
            &[&company_code],
        )
        .await
        .map_err(|e| pg_err("check proj_companies", e))?;
    if exists.is_some() {
        return Ok(());
    }
    let seq_i64 = seq as i64;
    tx.execute(
        "INSERT INTO proj_companies (company_code, legal_name, currency, profile, data_json, updated_seq) \
         VALUES ($1, $2, 'USD', 'standard', '{}', $3) ON CONFLICT (company_code) DO NOTHING",
        &[&company_code, &company_code, &seq_i64],
    )
    .await
    .map_err(|e| pg_err("insert proj_companies", e))?;
    sync_companies_json_pg(tx).await
}

async fn project_event_pg(tx: &Transaction<'_>, ev: &EventEnvelope, seq: u64) -> ErpResult<()> {
    let seq_str = seq.to_string();
    let seq_i64 = seq as i64;

    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('last_seq', $1) \
         ON CONFLICT (key) DO UPDATE \
         SET value = GREATEST(CAST(proj_meta.value AS BIGINT), CAST(EXCLUDED.value AS BIGINT))::TEXT",
        &[&seq_str],
    )
    .await
    .map_err(|e| pg_err("update last_seq", e))?;

    tx.execute(
        "INSERT INTO proj_meta (key, value) VALUES ('event_count', '1') \
         ON CONFLICT (key) DO UPDATE \
         SET value = (CAST(proj_meta.value AS BIGINT) + 1)::TEXT",
        &[],
    )
    .await
    .map_err(|e| pg_err("update event_count", e))?;

    ensure_company_tracked_pg(tx, ev.company.as_str(), seq).await?;

    if let Some(cu) = extract_company_profile_update(ev) {
        let existed = tx
            .query_opt(
                "SELECT 1 FROM proj_companies WHERE company_code = $1",
                &[&cu.company_code],
            )
            .await
            .map_err(|e| pg_err("check company profile", e))?;
        tx.execute(
            "INSERT INTO proj_companies (company_code, legal_name, currency, profile, data_json, updated_seq) \
             VALUES ($1,$2,$3,$4,$5,$6) \
             ON CONFLICT (company_code) DO UPDATE SET \
                legal_name = EXCLUDED.legal_name, \
                currency = EXCLUDED.currency, \
                profile = EXCLUDED.profile, \
                data_json = EXCLUDED.data_json, \
                updated_seq = EXCLUDED.updated_seq",
            &[
                &cu.company_code,
                &cu.legal_name,
                &cu.currency,
                &cu.profile,
                &cu.data_json,
                &seq_i64,
            ],
        )
        .await
        .map_err(|e| pg_err("upsert proj_companies", e))?;
        if existed.is_none() {
            sync_companies_json_pg(tx).await?;
        }
        if let Some(slug) = cu.tenant_slug {
            tx.execute(
                "INSERT INTO proj_meta (key, value) VALUES ('tenant_slug', $1) \
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                &[&slug],
            )
            .await
            .map_err(|e| pg_err("update tenant_slug", e))?;
        }
        if let Some(bp) = cu.business_profile {
            tx.execute(
                "INSERT INTO proj_meta (key, value) VALUES ('business_profile', $1) \
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                &[&bp],
            )
            .await
            .map_err(|e| pg_err("update business_profile", e))?;
        }
    }

    // GL Entries & GL Balances
    if let Some(gl) = extract_gl_projection(ev, seq) {
        let gl_seq = gl.seq as i64;
        tx.execute(
            "INSERT INTO proj_gl_entries \
             (event_id, seq, company, posting_date, period, source_event_id, memo, reversed_by, payload_json) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,NULL,$8) \
             ON CONFLICT (event_id) DO UPDATE SET \
                seq = EXCLUDED.seq, \
                posting_date = EXCLUDED.posting_date, \
                period = EXCLUDED.period, \
                source_event_id = EXCLUDED.source_event_id, \
                memo = EXCLUDED.memo, \
                payload_json = EXCLUDED.payload_json",
            &[
                &gl.event_id,
                &gl_seq,
                &gl.company,
                &gl.posting_date,
                &gl.period,
                &gl.source_event_id,
                &gl.memo,
                &gl.payload_json,
            ],
        )
        .await
        .map_err(|e| pg_err("upsert proj_gl_entries", e))?;

        if let Some(ref rev_ev_id) = gl.reverses_event_id {
            tx.execute(
                "UPDATE proj_gl_entries SET reversed_by = $1 WHERE event_id = $2",
                &[&gl.event_id, rev_ev_id],
            )
            .await
            .map_err(|e| pg_err("mark reversed gl entry by event_id", e))?;
        }
        if let Some(ref rev_entry_id) = gl.reverses_entry_id {
            tx.execute(
                "UPDATE proj_gl_entries SET reversed_by = $1 \
                 WHERE company = $2 AND reversed_by IS NULL AND (payload_json::jsonb)->>'id' = $3",
                &[&gl.event_id, &gl.company, rev_entry_id],
            )
            .await
            .map_err(|e| pg_err("mark reversed gl entry by entry id", e))?;
        }

        for delta in &gl.balance_deltas {
            let existing = tx
                .query_opt(
                    "SELECT debit_cents, credit_cents, functional_debit_str, functional_credit_str \
                     FROM proj_gl_balances \
                     WHERE company = $1 AND account_code = $2 AND period = $3 AND currency = $4",
                    &[&delta.company, &delta.account_code, &delta.period, &delta.currency],
                )
                .await
                .map_err(|e| pg_err("read proj_gl_balances", e))?;

            let (dc, cc, fd, fc) = match existing {
                Some(row) => {
                    let old_dc: i64 = row.get(0);
                    let old_cc: i64 = row.get(1);
                    let old_fd: String = row.get(2);
                    let old_fc: String = row.get(3);
                    (
                        old_dc.saturating_add(delta.debit_cents),
                        old_cc.saturating_add(delta.credit_cents),
                        add_decimal_str(&old_fd, delta.functional_debit),
                        add_decimal_str(&old_fc, delta.functional_credit),
                    )
                }
                None => (
                    delta.debit_cents,
                    delta.credit_cents,
                    format_decimal(delta.functional_debit),
                    format_decimal(delta.functional_credit),
                ),
            };

            tx.execute(
                "INSERT INTO proj_gl_balances \
                 (company, account_code, period, currency, debit_cents, credit_cents, functional_debit_str, functional_credit_str) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8) \
                 ON CONFLICT (company, account_code, period, currency) DO UPDATE SET \
                    debit_cents = EXCLUDED.debit_cents, \
                    credit_cents = EXCLUDED.credit_cents, \
                    functional_debit_str = EXCLUDED.functional_debit_str, \
                    functional_credit_str = EXCLUDED.functional_credit_str",
                &[
                    &delta.company,
                    &delta.account_code,
                    &delta.period,
                    &delta.currency,
                    &dc,
                    &cc,
                    &fd,
                    &fc,
                ],
            )
            .await
            .map_err(|e| pg_err("upsert proj_gl_balances", e))?;
        }
    }

    // Stock Positions
    for delta in extract_stock_deltas(ev) {
        let existing = tx
            .query_opt(
                "SELECT qty_str, value_str FROM proj_stock_positions WHERE key_hash = $1",
                &[&delta.key_hash],
            )
            .await
            .map_err(|e| pg_err("read proj_stock_positions", e))?;

        let (qty_str, value_str) = match existing {
            Some(row) => {
                let old_q: String = row.get(0);
                let old_v: String = row.get(1);
                (
                    add_decimal_str(&old_q, delta.qty_delta),
                    add_decimal_str(&old_v, delta.value_delta),
                )
            }
            None => (
                format_decimal(delta.qty_delta),
                format_decimal(delta.value_delta),
            ),
        };

        tx.execute(
            "INSERT INTO proj_stock_positions \
             (key_hash, company, plant, sloc, part_id, revision, lot_id, serial_no, bucket, wbs, qty_str, value_str, currency, updated_seq) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) \
             ON CONFLICT (key_hash) DO UPDATE SET \
                qty_str = EXCLUDED.qty_str, \
                value_str = EXCLUDED.value_str, \
                currency = EXCLUDED.currency, \
                updated_seq = EXCLUDED.updated_seq",
            &[
                &delta.key_hash,
                &delta.company,
                &delta.plant,
                &delta.sloc,
                &delta.part_id,
                &delta.revision,
                &delta.lot_id,
                &delta.serial_no,
                &delta.bucket,
                &delta.wbs,
                &qty_str,
                &value_str,
                &delta.currency,
                &seq_i64,
            ],
        )
        .await
        .map_err(|e| pg_err("upsert proj_stock_positions", e))?;
    }

    // Documents
    for doc_proj in extract_document_projections(ev) {
        match doc_proj {
            DocumentProjection::Upsert {
                doc_id,
                doc_kind,
                company,
                party_id,
                status,
                doc_date,
                due_date,
                total,
                balance,
                currency,
                payload,
                replace_payload,
            } => {
                let existing = tx
                    .query_opt(
                        "SELECT party_id, status, doc_date, due_date, total_str, balance_str, currency, payload_json \
                         FROM proj_documents WHERE doc_id = $1",
                        &[&doc_id],
                    )
                    .await
                    .map_err(|e| pg_err("read proj_documents", e))?;

                let (fp, fs, fdd, fdue, ftot, fbal, fccy, fpay) = match existing {
                    Some(row) => {
                        let ep: Option<String> = row.get(0);
                        let es: String = row.get(1);
                        let edd: Option<String> = row.get(2);
                        let edue: Option<String> = row.get(3);
                        let etot: String = row.get(4);
                        let ebal: String = row.get(5);
                        let eccy: String = row.get(6);
                        let epay: String = row.get(7);
                        let merged = if replace_payload {
                            serde_json::to_string(&payload).unwrap_or(epay)
                        } else {
                            merge_json_payload(&epay, &payload)
                        };
                        (
                            party_id.or(ep),
                            status.unwrap_or(es),
                            doc_date.or(edd),
                            due_date.or(edue),
                            total.map(format_decimal).unwrap_or(etot),
                            balance.map(format_decimal).unwrap_or(ebal),
                            currency.unwrap_or(eccy),
                            merged,
                        )
                    }
                    None => {
                        let tot = total.map(format_decimal).unwrap_or_else(|| "0".to_string());
                        let bal = balance.map(format_decimal).unwrap_or_else(|| tot.clone());
                        (
                            party_id,
                            status.unwrap_or_else(|| "open".to_string()),
                            doc_date,
                            due_date,
                            tot,
                            bal,
                            currency.unwrap_or_else(|| "USD".to_string()),
                            serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string()),
                        )
                    }
                };

                tx.execute(
                    "INSERT INTO proj_documents \
                     (doc_id, doc_kind, company, party_id, status, doc_date, due_date, total_str, balance_str, currency, payload_json, updated_seq) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) \
                     ON CONFLICT (doc_id) DO UPDATE SET \
                        doc_kind = EXCLUDED.doc_kind, \
                        company = EXCLUDED.company, \
                        party_id = EXCLUDED.party_id, \
                        status = EXCLUDED.status, \
                        doc_date = EXCLUDED.doc_date, \
                        due_date = EXCLUDED.due_date, \
                        total_str = EXCLUDED.total_str, \
                        balance_str = EXCLUDED.balance_str, \
                        currency = EXCLUDED.currency, \
                        payload_json = EXCLUDED.payload_json, \
                        updated_seq = EXCLUDED.updated_seq",
                    &[
                        &doc_id, &doc_kind, &company, &fp, &fs, &fdd, &fdue, &ftot, &fbal, &fccy,
                        &fpay, &seq_i64,
                    ],
                )
                .await
                .map_err(|e| pg_err("upsert proj_documents", e))?;
            }
            DocumentProjection::ApplyPayment {
                doc_id,
                amount,
                settled_status,
            } => {
                if let Some(row) = tx
                    .query_opt(
                        "SELECT balance_str FROM proj_documents WHERE doc_id = $1",
                        &[&doc_id],
                    )
                    .await
                    .map_err(|e| pg_err("read proj_documents balance", e))?
                {
                    let ebal: String = row.get(0);
                    let (new_bal, remaining) = sub_decimal_str(&ebal, amount);
                    let next_status = if remaining <= Decimal::ZERO {
                        settled_status
                    } else {
                        "partially_paid".to_string()
                    };
                    tx.execute(
                        "UPDATE proj_documents SET balance_str = $1, status = $2, updated_seq = $3 WHERE doc_id = $4",
                        &[&new_bal, &next_status, &seq_i64, &doc_id],
                    )
                    .await
                    .map_err(|e| pg_err("update proj_documents payment", e))?;
                }
            }
        }
    }

    // Planned Orders
    if let Some(plo) = extract_planned_order_projection(ev) {
        match plo {
            PlannedOrderProjection::Upsert {
                plo_id,
                company,
                plant,
                part_id,
                segment,
                kind,
                firmed,
                qty_str,
                due_date,
                start_date,
                payload_json,
            } => {
                tx.execute(
                    "INSERT INTO proj_planned_orders \
                     (plo_id, company, plant, part_id, segment, kind, firmed, qty_str, due_date, start_date, payload_json, updated_seq) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) \
                     ON CONFLICT (plo_id) DO UPDATE SET \
                        plant = EXCLUDED.plant, \
                        part_id = EXCLUDED.part_id, \
                        segment = EXCLUDED.segment, \
                        kind = EXCLUDED.kind, \
                        firmed = EXCLUDED.firmed, \
                        qty_str = EXCLUDED.qty_str, \
                        due_date = EXCLUDED.due_date, \
                        start_date = EXCLUDED.start_date, \
                        payload_json = EXCLUDED.payload_json, \
                        updated_seq = EXCLUDED.updated_seq",
                    &[
                        &plo_id,
                        &company,
                        &plant,
                        &part_id,
                        &segment,
                        &kind,
                        &firmed,
                        &qty_str,
                        &due_date,
                        &start_date,
                        &payload_json,
                        &seq_i64,
                    ],
                )
                .await
                .map_err(|e| pg_err("upsert proj_planned_orders", e))?;
            }
            PlannedOrderProjection::Firm { plo_id, firmed } => {
                tx.execute(
                    "UPDATE proj_planned_orders SET firmed = $1, updated_seq = $2 WHERE plo_id = $3",
                    &[&firmed, &seq_i64, &plo_id],
                )
                .await
                .map_err(|e| pg_err("firm proj_planned_orders", e))?;
            }
            PlannedOrderProjection::Delete { plo_id } => {
                tx.execute(
                    "DELETE FROM proj_planned_orders WHERE plo_id = $1",
                    &[&plo_id],
                )
                .await
                .map_err(|e| pg_err("delete proj_planned_orders", e))?;
            }
        }
    }

    // Bank Lines
    if let Some(bank) = extract_bank_line_projection(ev) {
        match bank {
            BankLineProjection::Upsert {
                line_id,
                company,
                account_code,
                posted_date,
                amount_str,
                status,
                fitid,
                check_num,
                payload_json,
            } => {
                tx.execute(
                    "INSERT INTO proj_bank_lines \
                     (line_id, company, account_code, posted_date, amount_str, status, fitid, check_num, matched_event_id, payload_json, updated_seq) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,NULL,$9,$10) \
                     ON CONFLICT (line_id) DO UPDATE SET \
                        account_code = EXCLUDED.account_code, \
                        posted_date = EXCLUDED.posted_date, \
                        amount_str = EXCLUDED.amount_str, \
                        status = CASE WHEN proj_bank_lines.status IN ('matched', 'reconciled') AND EXCLUDED.status != 'removed' \
                                      THEN proj_bank_lines.status ELSE EXCLUDED.status END, \
                        fitid = COALESCE(EXCLUDED.fitid, proj_bank_lines.fitid), \
                        check_num = COALESCE(EXCLUDED.check_num, proj_bank_lines.check_num), \
                        payload_json = EXCLUDED.payload_json, \
                        updated_seq = EXCLUDED.updated_seq",
                    &[
                        &line_id,
                        &company,
                        &account_code,
                        &posted_date,
                        &amount_str,
                        &status,
                        &fitid,
                        &check_num,
                        &payload_json,
                        &seq_i64,
                    ],
                )
                .await
                .map_err(|e| pg_err("upsert proj_bank_lines", e))?;
            }
            BankLineProjection::Match {
                line_id,
                matched_event_id,
            } => {
                tx.execute(
                    "UPDATE proj_bank_lines SET status = 'matched', matched_event_id = $1, updated_seq = $2 WHERE line_id = $3",
                    &[&matched_event_id, &seq_i64, &line_id],
                )
                .await
                .map_err(|e| pg_err("match proj_bank_lines", e))?;
            }
            BankLineProjection::Unmatch { line_id } => {
                tx.execute(
                    "UPDATE proj_bank_lines SET status = 'unmatched', matched_event_id = NULL, updated_seq = $1 WHERE line_id = $2",
                    &[&seq_i64, &line_id],
                )
                .await
                .map_err(|e| pg_err("unmatch proj_bank_lines", e))?;
            }
            BankLineProjection::Reconcile { line_ids } => {
                for lid in &line_ids {
                    tx.execute(
                        "UPDATE proj_bank_lines SET status = 'reconciled', updated_seq = $1 WHERE line_id = $2",
                        &[&seq_i64, lid],
                    )
                    .await
                    .map_err(|e| pg_err("reconcile proj_bank_lines", e))?;
                }
            }
        }
    }

    // PM Outages
    if let Some(pm) = extract_pm_outage_projection(ev) {
        match pm {
            PmOutageProjection::Upsert {
                outage_id,
                company,
                plant,
                work_center_id,
                equipment_id,
                start_date,
                duration_hours_str,
                active,
                payload_json,
            } => {
                tx.execute(
                    "INSERT INTO proj_pm_outages \
                     (outage_id, company, plant, work_center_id, equipment_id, start_date, duration_hours_str, active, payload_json, updated_seq) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) \
                     ON CONFLICT (outage_id) DO UPDATE SET \
                        plant = EXCLUDED.plant, \
                        work_center_id = EXCLUDED.work_center_id, \
                        equipment_id = EXCLUDED.equipment_id, \
                        start_date = EXCLUDED.start_date, \
                        duration_hours_str = EXCLUDED.duration_hours_str, \
                        active = EXCLUDED.active, \
                        payload_json = EXCLUDED.payload_json, \
                        updated_seq = EXCLUDED.updated_seq",
                    &[
                        &outage_id,
                        &company,
                        &plant,
                        &work_center_id,
                        &equipment_id,
                        &start_date,
                        &duration_hours_str,
                        &active,
                        &payload_json,
                        &seq_i64,
                    ],
                )
                .await
                .map_err(|e| pg_err("upsert proj_pm_outages", e))?;
            }
            PmOutageProjection::UpdateStatus {
                outage_id,
                active,
                start_date,
                duration_hours_str,
                payload,
            } => {
                if let Some(row) = tx
                    .query_opt(
                        "SELECT start_date, duration_hours_str, payload_json FROM proj_pm_outages WHERE outage_id = $1",
                        &[&outage_id],
                    )
                    .await
                    .map_err(|e| pg_err("read proj_pm_outages", e))?
                {
                    let old_start: String = row.get(0);
                    let old_dur: String = row.get(1);
                    let old_pay: String = row.get(2);
                    let next_start = start_date.unwrap_or(old_start);
                    let next_dur = duration_hours_str.unwrap_or(old_dur);
                    let next_pay = merge_json_payload(&old_pay, &payload);
                    tx.execute(
                        "UPDATE proj_pm_outages SET active = $1, start_date = $2, duration_hours_str = $3, payload_json = $4, updated_seq = $5 WHERE outage_id = $6",
                        &[&active, &next_start, &next_dur, &next_pay, &seq_i64, &outage_id],
                    )
                    .await
                    .map_err(|e| pg_err("update proj_pm_outages", e))?;
                }
            }
        }
    }

    // Proposals
    if let Some(prop) = extract_proposal_projection(ev) {
        match prop {
            ProposalProjection::Upsert {
                proposal_id,
                company,
                area,
                kind,
                status,
                proposed_by,
                verification_passed,
                payload_json,
            } => {
                tx.execute(
                    "INSERT INTO proj_proposals \
                     (proposal_id, company, area, kind, status, proposed_by, verification_passed, payload_json, updated_seq) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) \
                     ON CONFLICT (proposal_id) DO UPDATE SET \
                        area = EXCLUDED.area, \
                        kind = EXCLUDED.kind, \
                        status = EXCLUDED.status, \
                        proposed_by = EXCLUDED.proposed_by, \
                        verification_passed = EXCLUDED.verification_passed, \
                        payload_json = EXCLUDED.payload_json, \
                        updated_seq = EXCLUDED.updated_seq",
                    &[
                        &proposal_id,
                        &company,
                        &area,
                        &kind,
                        &status,
                        &proposed_by,
                        &verification_passed,
                        &payload_json,
                        &seq_i64,
                    ],
                )
                .await
                .map_err(|e| pg_err("upsert proj_proposals", e))?;
            }
            ProposalProjection::UpdateStatus {
                proposal_id,
                status,
                payload,
            } => {
                if let Some(row) = tx
                    .query_opt(
                        "SELECT payload_json FROM proj_proposals WHERE proposal_id = $1",
                        &[&proposal_id],
                    )
                    .await
                    .map_err(|e| pg_err("read proj_proposals", e))?
                {
                    let old_pay: String = row.get(0);
                    let next_pay = merge_json_payload(&old_pay, &payload);
                    tx.execute(
                        "UPDATE proj_proposals SET status = $1, payload_json = $2, updated_seq = $3 WHERE proposal_id = $4",
                        &[&status, &next_pay, &seq_i64, &proposal_id],
                    )
                    .await
                    .map_err(|e| pg_err("update proj_proposals", e))?;
                }
            }
        }
    }

    Ok(())
}
