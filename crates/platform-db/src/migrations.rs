//! Versioned SQLite schema migrations (`_schema_migrations` + `PRAGMA user_version`).

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{ErpError, ErpResult};

/// Current built-in schema version applied by `bomcad-platform-db`.
pub const LATEST_SCHEMA_VERSION: u32 = 1;

/// Static versioned SQL migration definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Record of a migration persisted in `_schema_migrations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedMigration {
    pub version: u32,
    pub name: String,
    pub applied_at: String,
}

/// Bootstrap DDL creating the migration history table.
const MIGRATION_TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS _schema_migrations (
    version    INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    applied_at TEXT    NOT NULL
);
"#;

/// Migration v1: canonical event log, checkpoints, and atomic CQRS materialized projection tables.
pub const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS events (
    seq            INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id       TEXT    NOT NULL UNIQUE,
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

CREATE INDEX IF NOT EXISTS idx_events_company_seq
    ON events(company, seq);
CREATE INDEX IF NOT EXISTS idx_events_agg_seq
    ON events(aggregate_type, aggregate_id, seq);
CREATE INDEX IF NOT EXISTS idx_events_company_agg_seq
    ON events(company, aggregate_type, aggregate_id, seq);
CREATE INDEX IF NOT EXISTS idx_events_type_seq
    ON events(event_type, seq);
CREATE INDEX IF NOT EXISTS idx_events_occurred_at
    ON events(occurred_at);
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

CREATE TABLE IF NOT EXISTS proj_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

INSERT OR IGNORE INTO proj_meta (key, value) VALUES ('last_seq', '0');
INSERT OR IGNORE INTO proj_meta (key, value) VALUES ('event_count', '0');
INSERT OR IGNORE INTO proj_meta (key, value) VALUES ('companies_json', '[]');

CREATE TABLE IF NOT EXISTS proj_companies (
    company_code TEXT    PRIMARY KEY,
    legal_name   TEXT    NOT NULL,
    currency     TEXT    NOT NULL,
    profile      TEXT    NOT NULL,
    data_json    TEXT    NOT NULL,
    updated_seq  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS proj_gl_balances (
    company               TEXT    NOT NULL,
    account_code          TEXT    NOT NULL,
    period                TEXT    NOT NULL,
    currency              TEXT    NOT NULL,
    debit_cents           INTEGER NOT NULL,
    credit_cents          INTEGER NOT NULL,
    functional_debit_str  TEXT    NOT NULL,
    functional_credit_str TEXT    NOT NULL,
    PRIMARY KEY (company, account_code, period, currency)
);

CREATE TABLE IF NOT EXISTS proj_gl_entries (
    event_id        TEXT    PRIMARY KEY,
    seq             INTEGER NOT NULL,
    company         TEXT    NOT NULL,
    posting_date    TEXT    NOT NULL,
    period          TEXT    NOT NULL,
    source_event_id TEXT,
    memo            TEXT,
    reversed_by     TEXT,
    payload_json    TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_gl_entries_company_period
    ON proj_gl_entries(company, period, posting_date);
CREATE INDEX IF NOT EXISTS idx_proj_gl_entries_company_seq
    ON proj_gl_entries(company, seq);

CREATE TABLE IF NOT EXISTS proj_stock_positions (
    key_hash    TEXT    PRIMARY KEY,
    company     TEXT    NOT NULL,
    plant       TEXT    NOT NULL,
    sloc        TEXT    NOT NULL,
    part_id     TEXT    NOT NULL,
    revision    TEXT    NOT NULL,
    lot_id      TEXT    NOT NULL,
    serial_no   TEXT    NOT NULL,
    bucket      TEXT    NOT NULL,
    wbs         TEXT    NOT NULL,
    qty_str     TEXT    NOT NULL,
    value_str   TEXT    NOT NULL,
    currency    TEXT    NOT NULL,
    updated_seq INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_stock_company_plant_part
    ON proj_stock_positions(company, plant, part_id);
CREATE INDEX IF NOT EXISTS idx_proj_stock_company_part
    ON proj_stock_positions(company, part_id);

CREATE TABLE IF NOT EXISTS proj_documents (
    doc_id       TEXT    PRIMARY KEY,
    doc_kind     TEXT    NOT NULL,
    company      TEXT    NOT NULL,
    party_id     TEXT,
    status       TEXT    NOT NULL,
    doc_date     TEXT,
    due_date     TEXT,
    total_str    TEXT    NOT NULL,
    balance_str  TEXT    NOT NULL,
    currency     TEXT    NOT NULL,
    payload_json TEXT    NOT NULL,
    updated_seq  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_documents_company_kind_status
    ON proj_documents(company, doc_kind, status);
CREATE INDEX IF NOT EXISTS idx_proj_documents_company_party
    ON proj_documents(company, party_id);

CREATE TABLE IF NOT EXISTS proj_planned_orders (
    plo_id       TEXT    PRIMARY KEY,
    company      TEXT    NOT NULL,
    plant        TEXT    NOT NULL,
    part_id      TEXT    NOT NULL,
    segment      TEXT    NOT NULL,
    kind         TEXT    NOT NULL,
    firmed       INTEGER NOT NULL DEFAULT 0,
    qty_str      TEXT    NOT NULL,
    due_date     TEXT    NOT NULL,
    start_date   TEXT    NOT NULL,
    payload_json TEXT    NOT NULL,
    updated_seq  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_planned_orders_company_plant_part
    ON proj_planned_orders(company, plant, part_id);
CREATE INDEX IF NOT EXISTS idx_proj_planned_orders_company_due
    ON proj_planned_orders(company, due_date);

CREATE TABLE IF NOT EXISTS proj_bank_lines (
    line_id          TEXT    PRIMARY KEY,
    company          TEXT    NOT NULL,
    account_code     TEXT    NOT NULL,
    posted_date      TEXT    NOT NULL,
    amount_str       TEXT    NOT NULL,
    status           TEXT    NOT NULL,
    fitid            TEXT,
    check_num        TEXT,
    matched_event_id TEXT,
    payload_json     TEXT    NOT NULL,
    updated_seq      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_bank_lines_company_acct_status
    ON proj_bank_lines(company, account_code, status);
CREATE INDEX IF NOT EXISTS idx_proj_bank_lines_company_fitid
    ON proj_bank_lines(company, fitid) WHERE fitid IS NOT NULL;

CREATE TABLE IF NOT EXISTS proj_pm_outages (
    outage_id          TEXT    PRIMARY KEY,
    company            TEXT    NOT NULL,
    plant              TEXT    NOT NULL,
    work_center_id     TEXT    NOT NULL,
    equipment_id       TEXT    NOT NULL,
    start_date         TEXT    NOT NULL,
    duration_hours_str TEXT    NOT NULL,
    active             INTEGER NOT NULL DEFAULT 1,
    payload_json       TEXT    NOT NULL,
    updated_seq        INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_pm_outages_company_plant_wc
    ON proj_pm_outages(company, plant, work_center_id, active);

CREATE TABLE IF NOT EXISTS proj_proposals (
    proposal_id         TEXT    PRIMARY KEY,
    company             TEXT    NOT NULL,
    area                TEXT    NOT NULL,
    kind                TEXT    NOT NULL,
    status              TEXT    NOT NULL,
    proposed_by         TEXT    NOT NULL,
    verification_passed INTEGER NOT NULL,
    payload_json        TEXT    NOT NULL,
    updated_seq         INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_proposals_company_status
    ON proj_proposals(company, status);
CREATE INDEX IF NOT EXISTS idx_proj_proposals_company_area_status
    ON proj_proposals(company, area, status);

CREATE TABLE IF NOT EXISTS proj_sequences (
    seq_key  TEXT    PRIMARY KEY,
    next_val INTEGER NOT NULL
);
"#;

/// Ordered built-in schema migrations.
pub const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "v1_canonical_events_and_cqrs_projections",
    sql: MIGRATION_V1_SQL,
}];

/// Returns the current SQLite `PRAGMA user_version`.
pub fn current_schema_version(conn: &Connection) -> ErpResult<u32> {
    let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(version)
}

/// Lists all applied migrations ordered by version ascending.
pub fn applied_migrations(conn: &Connection) -> ErpResult<Vec<AppliedMigration>> {
    let mut stmt = conn.prepare(
        "SELECT version, name, applied_at FROM _schema_migrations ORDER BY version ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(AppliedMigration {
            version: r.get::<_, u32>(0)?,
            name: r.get::<_, String>(1)?,
            applied_at: r.get::<_, String>(2)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Runs all pending built-in migrations atomically inside `BEGIN IMMEDIATE` transactions,
/// recording each version in `_schema_migrations` and updating `PRAGMA user_version`.
pub fn run_migrations(conn: &mut Connection) -> ErpResult<u32> {
    conn.execute_batch(MIGRATION_TABLE_DDL)?;

    for migration in MIGRATIONS {
        apply_migration_if_pending(conn, migration.version, migration.name, migration.sql)?;
    }

    current_schema_version(conn)
}

/// Applies an extension migration (e.g. from downstream domain crates sharing the tenant DB)
/// if its `version` has not yet been recorded in `_schema_migrations`.
/// Returns `Ok(true)` if applied, `Ok(false)` if already present.
pub fn apply_custom_migration(
    conn: &mut Connection,
    version: u32,
    name: &str,
    sql: &str,
) -> ErpResult<bool> {
    if version == 0 {
        return Err(ErpError::Validation(
            "migration version must be >= 1".into(),
        ));
    }
    if name.trim().is_empty() {
        return Err(ErpError::Validation(
            "migration name must not be empty".into(),
        ));
    }
    conn.execute_batch(MIGRATION_TABLE_DDL)?;
    apply_migration_if_pending(conn, version, name, sql)
}

fn apply_migration_if_pending(
    conn: &mut Connection,
    version: u32,
    name: &str,
    sql: &str,
) -> ErpResult<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<String> = tx
        .query_row(
            "SELECT name FROM _schema_migrations WHERE version = ?1",
            params![version],
            |r| r.get(0),
        )
        .optional()?;

    if let Some(existing_name) = existing {
        if existing_name != name {
            return Err(ErpError::Storage(format!(
                "migration version {version} conflict: recorded as '{existing_name}', attempted '{name}'"
            )));
        }
        let current_uv: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > current_uv {
            tx.execute_batch(&format!("PRAGMA user_version = {version};"))?;
        }
        tx.commit()?;
        return Ok(false);
    }

    tx.execute_batch(sql)?;
    tx.execute(
        "INSERT INTO _schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
        params![version, name, Utc::now().to_rfc3339()],
    )?;
    let current_uv: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > current_uv {
        tx.execute_batch(&format!("PRAGMA user_version = {version};"))?;
    }
    tx.commit()?;
    Ok(true)
}
