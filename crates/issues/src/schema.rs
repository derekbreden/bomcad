use bomcad_erp_core::ErpResult;
use rusqlite::{Connection, OptionalExtension};

/// Idempotent SQLite DDL for issue tracking tables stored inside a tenant database.
pub const ISSUES_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS issues_projects (
    project_key         TEXT PRIMARY KEY,
    name                TEXT NOT NULL,
    description         TEXT NOT NULL DEFAULT '',
    company             TEXT NOT NULL,
    board_kind          TEXT NOT NULL,
    lead_id             TEXT,
    default_assignee_id TEXT,
    workflow_json       TEXT NOT NULL,
    next_issue_number   INTEGER NOT NULL DEFAULT 1,
    archived            INTEGER NOT NULL DEFAULT 0,
    version             INTEGER NOT NULL DEFAULT 1,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_issues_projects_company
    ON issues_projects (company, archived);

CREATE TABLE IF NOT EXISTS issues_sprints (
    id           TEXT PRIMARY KEY,
    project_key  TEXT NOT NULL REFERENCES issues_projects(project_key),
    name         TEXT NOT NULL,
    goal         TEXT NOT NULL DEFAULT '',
    state        TEXT NOT NULL,
    start_date   TEXT,
    end_date     TEXT,
    started_at   TEXT,
    completed_at TEXT,
    completed_issues    INTEGER NOT NULL DEFAULT 0,
    completed_points    INTEGER NOT NULL DEFAULT 0,
    rolled_over_issues  INTEGER NOT NULL DEFAULT 0,
    rolled_over_points  INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_issues_sprints_project_state
    ON issues_sprints (project_key, state, created_at);

CREATE TABLE IF NOT EXISTS issues_purchase_limits (
    id INTEGER PRIMARY KEY,
    company TEXT NOT NULL,
    project_key TEXT NOT NULL REFERENCES issues_projects(project_key),
    account TEXT NOT NULL,
    currency TEXT NOT NULL,
    entry TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_issues_limits_company ON issues_purchase_limits(company, id);

CREATE TABLE IF NOT EXISTS issues_release_decisions (
    id        INTEGER PRIMARY KEY,
    sprint_id TEXT NOT NULL REFERENCES issues_sprints(id),
    decision  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_issues_release_sprint ON issues_release_decisions(sprint_id, id);

CREATE TABLE IF NOT EXISTS issues_release_delivery (
    id        INTEGER PRIMARY KEY,
    sprint_id TEXT NOT NULL REFERENCES issues_sprints(id),
    event     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_issues_delivery_sprint ON issues_release_delivery(sprint_id, id);

CREATE TABLE IF NOT EXISTS issues_items (
    id                TEXT PRIMARY KEY,
    issue_key         TEXT NOT NULL UNIQUE,
    project_key       TEXT NOT NULL REFERENCES issues_projects(project_key),
    company           TEXT NOT NULL,
    issue_type        TEXT NOT NULL,
    title             TEXT NOT NULL,
    description       TEXT NOT NULL DEFAULT '',
    status            TEXT NOT NULL,
    status_category   TEXT NOT NULL,
    priority          TEXT NOT NULL,
    priority_weight   INTEGER NOT NULL,
    resolution        TEXT,
    assignee_id       TEXT,
    reporter_id       TEXT NOT NULL,
    parent_key        TEXT,
    sprint_id         TEXT REFERENCES issues_sprints(id),
    story_points      INTEGER,
    estimate_minutes  INTEGER,
    logged_minutes    INTEGER NOT NULL DEFAULT 0,
    rank              INTEGER NOT NULL,
    labels_json       TEXT NOT NULL DEFAULT '[]',
    components_json   TEXT NOT NULL DEFAULT '[]',
    due_date          TEXT,
    custom_fields_json TEXT NOT NULL DEFAULT '{}',
    search_text       TEXT NOT NULL,
    version           INTEGER NOT NULL DEFAULT 1,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    resolved_at       TEXT
);

CREATE INDEX IF NOT EXISTS idx_issues_items_project_status_rank
    ON issues_items (project_key, status, rank);
CREATE INDEX IF NOT EXISTS idx_issues_items_project_sprint
    ON issues_items (project_key, sprint_id, rank);
CREATE INDEX IF NOT EXISTS idx_issues_items_assignee
    ON issues_items (assignee_id, status_category);
CREATE INDEX IF NOT EXISTS idx_issues_items_parent
    ON issues_items (parent_key);
CREATE INDEX IF NOT EXISTS idx_issues_items_company
    ON issues_items (company, status_category);

CREATE TABLE IF NOT EXISTS issues_comments (
    id            TEXT PRIMARY KEY,
    issue_key     TEXT NOT NULL REFERENCES issues_items(issue_key),
    author_id     TEXT NOT NULL,
    author_name   TEXT NOT NULL,
    body          TEXT NOT NULL,
    internal_only INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_issues_comments_issue
    ON issues_comments (issue_key, created_at);

CREATE TABLE IF NOT EXISTS issues_links (
    id           TEXT PRIMARY KEY,
    issue_key    TEXT NOT NULL REFERENCES issues_items(issue_key),
    target_kind  TEXT NOT NULL,
    relation     TEXT,
    target_key   TEXT,
    entity_kind  TEXT,
    entity_id    TEXT,
    label        TEXT,
    created_by   TEXT NOT NULL,
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_issues_links_issue
    ON issues_links (issue_key);
CREATE INDEX IF NOT EXISTS idx_issues_links_target_issue
    ON issues_links (target_key) WHERE target_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_issues_links_entity
    ON issues_links (entity_kind, entity_id) WHERE entity_kind IS NOT NULL;

CREATE TABLE IF NOT EXISTS issues_attachments (
    id               TEXT PRIMARY KEY,
    issue_key        TEXT NOT NULL REFERENCES issues_items(issue_key),
    filename         TEXT NOT NULL,
    content_type     TEXT NOT NULL,
    size_bytes       INTEGER NOT NULL,
    sha256           TEXT NOT NULL,
    content_blob     BLOB NOT NULL,
    uploaded_by      TEXT NOT NULL,
    uploaded_by_name TEXT NOT NULL,
    created_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_issues_attachments_issue
    ON issues_attachments (issue_key, created_at);

CREATE TABLE IF NOT EXISTS issues_activity (
    id          TEXT PRIMARY KEY,
    issue_key   TEXT NOT NULL REFERENCES issues_items(issue_key),
    actor_id    TEXT NOT NULL,
    actor_name  TEXT NOT NULL,
    action      TEXT NOT NULL,
    field       TEXT,
    old_value   TEXT,
    new_value   TEXT,
    created_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_issues_activity_issue
    ON issues_activity (issue_key, created_at);
"#;

/// Creates all issue-tracking tables and indexes idempotently on a tenant SQLite connection.
pub fn ensure_issues_schema(conn: &Connection) -> ErpResult<()> {
    conn.execute_batch(ISSUES_SCHEMA_SQL)?;
    Ok(())
}

/// Returns `true` when the issue-tracking schema has already been created on `conn`.
pub(crate) fn has_issues_schema(conn: &Connection) -> ErpResult<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'issues_projects'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}
