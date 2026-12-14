use bomcad_erp_core::ErpResult;
use rusqlite::Connection;

/// Idempotent SQLite DDL for the unified master-data layer inside a tenant database.
pub const MASTER_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS master_sequences (
    seq_key TEXT PRIMARY KEY,
    next_val INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS master_accounts (
    code TEXT NOT NULL,
    company TEXT NOT NULL,
    name TEXT NOT NULL,
    account_type TEXT NOT NULL,
    parent_code TEXT,
    role TEXT,
    tax_line_hint TEXT,
    is_control INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (company, code)
);

CREATE INDEX IF NOT EXISTS idx_master_accounts_company_active
    ON master_accounts (company, is_active);

CREATE INDEX IF NOT EXISTS idx_master_accounts_company_parent
    ON master_accounts (company, parent_code);

CREATE INDEX IF NOT EXISTS idx_master_accounts_code
    ON master_accounts (code);

CREATE TABLE IF NOT EXISTS master_entities (
    entity_kind TEXT NOT NULL,
    id TEXT NOT NULL,
    company TEXT NOT NULL,
    code TEXT,
    name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    parent_id TEXT,
    search_text TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (entity_kind, id)
);

CREATE INDEX IF NOT EXISTS idx_master_entities_kind_company_status
    ON master_entities (entity_kind, company, status);

CREATE INDEX IF NOT EXISTS idx_master_entities_kind_company_code
    ON master_entities (entity_kind, company, code);

CREATE INDEX IF NOT EXISTS idx_master_entities_kind_parent
    ON master_entities (entity_kind, parent_id);

CREATE INDEX IF NOT EXISTS idx_master_entities_kind_updated
    ON master_entities (entity_kind, updated_at);
"#;

/// Creates all master-data tables and secondary indexes idempotently in the given tenant SQLite connection.
pub fn ensure_master_schema(conn: &Connection) -> ErpResult<()> {
    conn.execute_batch(MASTER_SCHEMA_SQL)?;
    Ok(())
}

/// Returns `true` when the master-data tables already exist in `conn`.
pub fn has_master_schema(conn: &Connection) -> ErpResult<bool> {
    let exists: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'master_entities')",
        [],
        |row| row.get(0),
    )?;
    Ok(exists != 0)
}
