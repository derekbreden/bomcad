//! Versioned SQLite schema migrations (`_schema_migrations` + `PRAGMA user_version`).

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{ErpError, ErpResult};

/// Current built-in schema version applied by `bomcad-platform-db`.
pub const LATEST_SCHEMA_VERSION: u32 = 6;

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
    doc_id       TEXT    NOT NULL,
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
    updated_seq  INTEGER NOT NULL,
    PRIMARY KEY(company, doc_kind, doc_id)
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

/// Migration v2: indexed PO/WO/SO/PR projections, MRP companion tables (STOs, PIRs, source lists,
/// quota arrangements, exception triage), persisted ECOs, tenant SHA-256 file vault metadata,
/// webhook idempotency ledger, and SAP HANA baseline master-data snapshot.
pub const MIGRATION_V2_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS proj_purchase_orders (
    po_id                  TEXT    PRIMARY KEY,
    company                TEXT    NOT NULL,
    plant                  TEXT    NOT NULL,
    vendor_id              TEXT    NOT NULL,
    status                 TEXT    NOT NULL,
    order_date             TEXT,
    expected_date          TEXT,
    currency               TEXT    NOT NULL,
    total_ordered_qty_str  TEXT    NOT NULL,
    total_received_qty_str TEXT    NOT NULL,
    is_subcontract         INTEGER NOT NULL DEFAULT 0,
    parent_wo_id           TEXT,
    payload_json           TEXT    NOT NULL,
    updated_seq            INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_po_company_status
    ON proj_purchase_orders(company, status);
CREATE INDEX IF NOT EXISTS idx_proj_po_company_plant
    ON proj_purchase_orders(company, plant);

CREATE TABLE IF NOT EXISTS proj_work_orders (
    wo_id             TEXT    PRIMARY KEY,
    company           TEXT    NOT NULL,
    plant             TEXT    NOT NULL,
    item_id           TEXT    NOT NULL,
    revision          TEXT    NOT NULL,
    status            TEXT    NOT NULL,
    qty_ordered_str   TEXT    NOT NULL,
    qty_completed_str TEXT    NOT NULL,
    qty_scrapped_str  TEXT    NOT NULL,
    start_date        TEXT,
    due_date          TEXT,
    sales_order_id    TEXT,
    wbs_id            TEXT,
    payload_json      TEXT    NOT NULL,
    updated_seq       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_wo_company_status
    ON proj_work_orders(company, status);
CREATE INDEX IF NOT EXISTS idx_proj_wo_company_plant_item
    ON proj_work_orders(company, plant, item_id);

CREATE TABLE IF NOT EXISTS proj_sales_orders (
    so_id                 TEXT    PRIMARY KEY,
    company               TEXT    NOT NULL,
    plant                 TEXT    NOT NULL,
    customer_id           TEXT    NOT NULL,
    status                TEXT    NOT NULL,
    order_date            TEXT,
    requested_date        TEXT,
    currency              TEXT    NOT NULL,
    total_ordered_qty_str TEXT    NOT NULL,
    total_shipped_qty_str TEXT    NOT NULL,
    payload_json          TEXT    NOT NULL,
    updated_seq           INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_so_company_status
    ON proj_sales_orders(company, status);

CREATE TABLE IF NOT EXISTS proj_requisitions (
    pr_id               TEXT    PRIMARY KEY,
    company             TEXT    NOT NULL,
    plant               TEXT    NOT NULL,
    item_id             TEXT    NOT NULL,
    qty_str             TEXT    NOT NULL,
    needed_date         TEXT,
    status              TEXT    NOT NULL,
    preferred_vendor_id TEXT,
    converted_po_id     TEXT,
    payload_json        TEXT    NOT NULL,
    updated_seq         INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_pr_company_status
    ON proj_requisitions(company, status);

CREATE TABLE IF NOT EXISTS proj_stos (
    sto_id              TEXT    PRIMARY KEY,
    company             TEXT    NOT NULL,
    supplying_plant     TEXT    NOT NULL,
    receiving_plant     TEXT    NOT NULL,
    part_id             TEXT    NOT NULL,
    qty_ordered_str     TEXT    NOT NULL,
    qty_in_transit_str  TEXT    NOT NULL,
    qty_received_str    TEXT    NOT NULL,
    due_date            TEXT,
    status              TEXT    NOT NULL,
    segment             TEXT,
    payload_json        TEXT    NOT NULL,
    updated_seq         INTEGER NOT NULL DEFAULT 0,
    updated_at          TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_stos_company_recv_part
    ON proj_stos(company, receiving_plant, part_id);
CREATE INDEX IF NOT EXISTS idx_proj_stos_company_status
    ON proj_stos(company, status);

CREATE TABLE IF NOT EXISTS proj_ecos (
    eco_id         TEXT PRIMARY KEY,
    company        TEXT NOT NULL,
    part_id        TEXT NOT NULL,
    from_rev       TEXT NOT NULL,
    to_rev         TEXT NOT NULL,
    title          TEXT NOT NULL,
    status         TEXT NOT NULL,
    process_kind   TEXT,
    before_file_id TEXT,
    after_file_id  TEXT,
    payload_json   TEXT NOT NULL,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_proj_ecos_company_part
    ON proj_ecos(company, part_id);
CREATE INDEX IF NOT EXISTS idx_proj_ecos_company_status
    ON proj_ecos(company, status);

CREATE TABLE IF NOT EXISTS mrp_pirs (
    pir_id           TEXT    PRIMARY KEY,
    company          TEXT    NOT NULL,
    plant            TEXT    NOT NULL,
    part_id          TEXT    NOT NULL,
    period_date      TEXT    NOT NULL,
    qty_str          TEXT    NOT NULL,
    consumed_qty_str TEXT    NOT NULL DEFAULT '0',
    consumption_mode TEXT    NOT NULL DEFAULT 'backward_forward',
    bwd_days         INTEGER NOT NULL DEFAULT 30,
    fwd_days         INTEGER NOT NULL DEFAULT 30,
    version          TEXT    NOT NULL DEFAULT '00',
    active           INTEGER NOT NULL DEFAULT 1,
    payload_json     TEXT    NOT NULL,
    updated_at       TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mrp_pirs_company_plant_part
    ON mrp_pirs(company, plant, part_id, period_date);

CREATE TABLE IF NOT EXISTS mrp_source_lists (
    id           TEXT    PRIMARY KEY,
    company      TEXT    NOT NULL,
    plant        TEXT    NOT NULL,
    part_id      TEXT    NOT NULL,
    vendor_id    TEXT    NOT NULL,
    valid_from   TEXT    NOT NULL,
    valid_to     TEXT    NOT NULL,
    fixed_vendor INTEGER NOT NULL DEFAULT 0,
    blocked      INTEGER NOT NULL DEFAULT 0,
    supply_plant TEXT,
    payload_json TEXT    NOT NULL,
    updated_at   TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mrp_source_lists_company_plant_part
    ON mrp_source_lists(company, plant, part_id);

CREATE TABLE IF NOT EXISTS mrp_quota_arrangements (
    id           TEXT PRIMARY KEY,
    company      TEXT NOT NULL,
    plant        TEXT NOT NULL,
    part_id      TEXT NOT NULL,
    valid_from   TEXT NOT NULL,
    valid_to     TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mrp_quota_company_plant_part
    ON mrp_quota_arrangements(company, plant, part_id);

CREATE TABLE IF NOT EXISTS mrp_exception_triage (
    company       TEXT NOT NULL,
    exception_key TEXT NOT NULL,
    status        TEXT NOT NULL,
    note          TEXT,
    updated_by    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    PRIMARY KEY (company, exception_key)
);

CREATE TABLE IF NOT EXISTS webhook_idempotency (
    provider          TEXT NOT NULL,
    external_event_id TEXT NOT NULL,
    company           TEXT,
    payload_sha256    TEXT NOT NULL,
    status            TEXT NOT NULL,
    processed_at      TEXT NOT NULL,
    response_json     TEXT,
    PRIMARY KEY (provider, external_event_id)
);

CREATE TABLE IF NOT EXISTS hana_baseline_master_snapshot (
    sandbox_id  TEXT NOT NULL,
    table_name  TEXT NOT NULL,
    row_key     TEXT NOT NULL,
    row_json    TEXT NOT NULL,
    captured_at TEXT NOT NULL,
    PRIMARY KEY (sandbox_id, table_name, row_key)
);

CREATE INDEX IF NOT EXISTS idx_hana_baseline_snapshot_sandbox_table
    ON hana_baseline_master_snapshot(sandbox_id, table_name);

CREATE TABLE IF NOT EXISTS tenant_files (
    file_id            TEXT    PRIMARY KEY,
    company            TEXT    NOT NULL,
    filename           TEXT    NOT NULL,
    mime_type          TEXT    NOT NULL,
    sha256             TEXT    NOT NULL,
    size_bytes         INTEGER NOT NULL,
    storage_rel_path   TEXT    NOT NULL,
    linked_entity_kind TEXT,
    linked_entity_id   TEXT,
    uploaded_by        TEXT    NOT NULL,
    created_at         TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tenant_files_company_sha256
    ON tenant_files(company, sha256);
CREATE INDEX IF NOT EXISTS idx_tenant_files_company_linked
    ON tenant_files(company, linked_entity_id);
"#;

/// Migration v3: configurable ECO approval workflows, sign-offs, checklists, comments,
/// CAD fit clearance rules & run history, drawing inspection balloons, and PDM columns
/// on `tenant_files`.
pub const MIGRATION_V3_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS eco_workflows (
    workflow_id             TEXT    PRIMARY KEY,
    company                 TEXT    NOT NULL,
    name                    TEXT    NOT NULL,
    lane                    TEXT    NOT NULL,
    stages_json             TEXT    NOT NULL,
    required_checklist_json TEXT    NOT NULL,
    required_artifacts_json TEXT    NOT NULL,
    block_self_approval     INTEGER NOT NULL DEFAULT 1,
    is_default              INTEGER NOT NULL DEFAULT 0,
    created_at              TEXT    NOT NULL,
    updated_at              TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_eco_workflows_company_lane
    ON eco_workflows(company, lane);

CREATE TABLE IF NOT EXISTS eco_signoffs (
    id         TEXT PRIMARY KEY,
    eco_id     TEXT NOT NULL,
    company    TEXT NOT NULL,
    stage_id   TEXT NOT NULL,
    stage_name TEXT NOT NULL,
    role       TEXT NOT NULL,
    actor_id   TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    decision   TEXT NOT NULL,
    comment    TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_eco_signoffs_company_eco
    ON eco_signoffs(company, eco_id, created_at);

CREATE TABLE IF NOT EXISTS eco_checklist_items (
    id             TEXT    PRIMARY KEY,
    eco_id         TEXT    NOT NULL,
    company        TEXT    NOT NULL,
    label          TEXT    NOT NULL,
    required       INTEGER NOT NULL DEFAULT 1,
    completed      INTEGER NOT NULL DEFAULT 0,
    completed_by   TEXT,
    completed_at   TEXT,
    linked_rule_id TEXT
);

CREATE INDEX IF NOT EXISTS idx_eco_checklist_company_eco
    ON eco_checklist_items(company, eco_id);

CREATE TABLE IF NOT EXISTS eco_comments (
    id            TEXT PRIMARY KEY,
    eco_id        TEXT NOT NULL,
    company       TEXT NOT NULL,
    author_id     TEXT NOT NULL,
    author_name   TEXT NOT NULL,
    body          TEXT NOT NULL,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    created_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_eco_comments_company_eco
    ON eco_comments(company, eco_id, created_at);

CREATE TABLE IF NOT EXISTS cad_fit_rules (
    rule_id          TEXT    PRIMARY KEY,
    company          TEXT    NOT NULL,
    part_id          TEXT    NOT NULL,
    name             TEXT    NOT NULL,
    solid_a          TEXT    NOT NULL,
    solid_b          TEXT    NOT NULL,
    min_clearance_mm REAL    NOT NULL,
    max_clearance_mm REAL,
    gate_eco         INTEGER NOT NULL DEFAULT 0,
    created_at       TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cad_fit_rules_company_part
    ON cad_fit_rules(company, part_id);

CREATE TABLE IF NOT EXISTS cad_fit_runs (
    run_id       TEXT PRIMARY KEY,
    company      TEXT NOT NULL,
    file_id      TEXT NOT NULL,
    part_id      TEXT NOT NULL,
    verdict      TEXT NOT NULL,
    results_json TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    actor_id     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cad_fit_runs_company_part
    ON cad_fit_runs(company, part_id, created_at);
CREATE INDEX IF NOT EXISTS idx_cad_fit_runs_company_file
    ON cad_fit_runs(company, file_id, created_at);

CREATE TABLE IF NOT EXISTS drawing_balloons (
    id                TEXT    PRIMARY KEY,
    file_id           TEXT    NOT NULL,
    company           TEXT    NOT NULL,
    plan_id           TEXT,
    characteristic_id TEXT,
    balloon_no        INTEGER NOT NULL,
    page              INTEGER NOT NULL DEFAULT 1,
    x_pct             REAL    NOT NULL,
    y_pct             REAL    NOT NULL,
    label             TEXT    NOT NULL,
    created_at        TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_drawing_balloons_company_file
    ON drawing_balloons(company, file_id, page, balloon_no);
"#;

/// Migration 4: persisted HTTP `Idempotency-Key` response cache for mutating tenant routes.
pub const MIGRATION_HTTP_IDEMPOTENCY_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS http_idempotency (
    actor_id        TEXT    NOT NULL,
    method          TEXT    NOT NULL,
    path_query      TEXT    NOT NULL,
    idem_key        TEXT    NOT NULL,
    request_sha256  TEXT    NOT NULL,
    status          TEXT    NOT NULL,
    response_status INTEGER,
    content_type    TEXT,
    response_body   BLOB,
    created_at      TEXT    NOT NULL,
    PRIMARY KEY (actor_id, method, path_query, idem_key)
);
"#;

/// Ordered built-in schema migrations.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "v1_canonical_events_and_cqrs_projections",
        sql: MIGRATION_V1_SQL,
    },
    Migration {
        version: 2,
        name: "v2_execution_mrp_files_and_hana_snapshot",
        sql: MIGRATION_V2_SQL,
    },
    Migration {
        version: 3,
        name: "v3_eco_workflows_cad_fit_balloons_and_pdm",
        sql: MIGRATION_V3_SQL,
    },
    Migration {
        version: 4,
        name: "http_idempotency_keys",
        sql: MIGRATION_HTTP_IDEMPOTENCY_SQL,
    },
    Migration {
        version: 5,
        name: "event_log_hash_chain",
        sql: "",
    },
    Migration {
        version: 6,
        name: "http_idempotency_commit_binding",
        sql: "",
    },
];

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
    if version == 2 {
        ensure_column_exists(&tx, "proj_stock_positions", "vfdat", "TEXT")?;
        ensure_column_exists(&tx, "proj_stock_positions", "hsdat", "TEXT")?;
    }
    if version == 3 {
        ensure_column_exists(&tx, "tenant_files", "doc_number", "TEXT")?;
        ensure_column_exists(&tx, "tenant_files", "revision", "TEXT")?;
        ensure_column_exists(
            &tx,
            "tenant_files",
            "pdm_state",
            "TEXT NOT NULL DEFAULT 'in_work'",
        )?;
        ensure_column_exists(&tx, "tenant_files", "checked_out_by", "TEXT")?;
        ensure_column_exists(&tx, "tenant_files", "checked_out_at", "TEXT")?;
        ensure_column_exists(&tx, "tenant_files", "supersedes_file_id", "TEXT")?;
        ensure_column_exists(&tx, "tenant_files", "eco_id", "TEXT")?;
        ensure_column_exists(&tx, "tenant_files", "linked_entity_kind", "TEXT")?;
        ensure_column_exists(&tx, "tenant_files", "linked_entity_id", "TEXT")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_tenant_files_company_doc
                 ON tenant_files(company, doc_number, revision);
             CREATE INDEX IF NOT EXISTS idx_tenant_files_company_eco
                 ON tenant_files(company, eco_id);
             CREATE INDEX IF NOT EXISTS idx_tenant_files_company_entity
                 ON tenant_files(company, linked_entity_kind, linked_entity_id);",
        )?;
    }
    if version == 5 {
        ensure_column_exists(&tx, "events", "prev_hash", "TEXT NOT NULL DEFAULT ''")?;
        ensure_column_exists(&tx, "events", "event_hash", "TEXT NOT NULL DEFAULT ''")?;
        crate::event_chain::backfill_event_hash_chain_in_tx(&tx)?;
    }
    if version == 6 {
        ensure_column_exists(&tx, "http_idempotency", "attempt_id", "TEXT")?;
        ensure_column_exists(&tx, "http_idempotency", "committed_event_ids", "TEXT")?;
        ensure_column_exists(&tx, "http_idempotency", "committed_aggregate_type", "TEXT")?;
        ensure_column_exists(&tx, "http_idempotency", "committed_aggregate_id", "TEXT")?;
    }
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

fn ensure_column_exists(
    conn: &Connection,
    table: &str,
    column: &str,
    col_type: &str,
) -> ErpResult<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for c in cols {
        if c?.eq_ignore_ascii_case(column) {
            return Ok(());
        }
    }
    match conn.execute_batch(&format!(
        "ALTER TABLE {table} ADD COLUMN {column} {col_type};"
    )) {
        Ok(()) => Ok(()),
        Err(e) if e.to_string().to_ascii_lowercase().contains("duplicate column name") => Ok(()),
        Err(e) => Err(e.into()),
    }
}
