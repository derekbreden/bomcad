//! Dialect-agnostic SAP HANA read-only SQL source abstraction and 4 concrete adapters:
//! - [`SqliteHanaMirrorSource`]: read-only SQLite HANA mirror (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`)
//! - [`PostgresHanaMirrorSource`] (`#[cfg(feature = "postgres")]`): read-only PostgreSQL HANA mirror (`SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`)
//! - [`HanaHttpSqlSource`]: HANA Cloud / XSA SQL-over-HTTPS adapter (`reqwest`, `wiremock`-tested)
//! - [`HanaCsvExportDirSource`]: SAP HANA `EXPORT "SAPHANADB"."*" AS CSV` directory reader (+ optional `DD03L.csv`)
//! - [`HanaMemorySource`]: dialect-agnostic in-memory snapshot adapter used for async-to-sync handoff and testing

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{SapBridgeError, SapBridgeResult};

/// Dialect-agnostic single row returned by any [`HanaSqlSource`], keyed by uppercase SAP column name.
pub type HanaRow = BTreeMap<String, String>;

/// Concrete source adapter kind recorded in sandbox lineage and coverage scorecards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HanaSourceKind {
    SqliteMirror,
    PostgresMirror,
    HttpSql,
    CsvExportDir,
    MemorySnapshot,
}

impl HanaSourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SqliteMirror => "sqlite_mirror",
            Self::PostgresMirror => "postgres_mirror",
            Self::HttpSql => "http_sql",
            Self::CsvExportDir => "csv_export_dir",
            Self::MemorySnapshot => "memory_snapshot",
        }
    }
}

impl fmt::Display for HanaSourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Column metadata discovered from HANA `SYS.TABLE_COLUMNS`, `information_schema.columns`,
/// SQLite `PRAGMA table_info`, or `DD03L.csv` + CSV headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HanaColumnMeta {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_custom_z: bool,
}

impl HanaColumnMeta {
    pub fn new(name: impl Into<String>, data_type: impl Into<String>, nullable: bool) -> Self {
        let upper = name.into().trim().to_ascii_uppercase();
        let is_custom_z = is_custom_z_column(&upper);
        Self {
            name: upper,
            data_type: data_type.into().trim().to_ascii_uppercase(),
            nullable,
            is_custom_z,
        }
    }
}

/// Returns `true` when an SAP column name is a customer append field (`ZZ_*`, `YY_*`, or `ZZ*`).
pub fn is_custom_z_column(col: &str) -> bool {
    let upper = col.trim().to_ascii_uppercase();
    upper.starts_with("ZZ_")
        || upper.starts_with("YY_")
        || (upper.starts_with("ZZ") && upper.len() > 2)
}

/// Returns `true` when an SAP table name is a customer custom table (`Z*` or `Y*`).
pub fn is_custom_z_table(table: &str) -> bool {
    let upper = table.trim().to_ascii_uppercase();
    upper.starts_with('Z') || upper.starts_with('Y')
}

/// Validates a SQL table or column identifier before quoting it into a dialect query.
pub fn validate_sql_identifier(ident: &str) -> SapBridgeResult<String> {
    let trimmed = ident.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(SapBridgeError::Validation(format!(
            "invalid SQL identifier length: '{trimmed}'"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '/')
    {
        return Err(SapBridgeError::Validation(format!(
            "unsafe SQL identifier rejected: '{trimmed}'"
        )));
    }
    Ok(trimmed.to_string())
}

fn quote_sql_ident(ident: &str) -> SapBridgeResult<String> {
    let safe = validate_sql_identifier(ident)?;
    Ok(format!("\"{}\"", safe.replace('"', "\"\"")))
}

/// Forbidden SQL keywords rejected anywhere outside string literals and comments by
/// [`validate_read_only_sql`].
const FORBIDDEN_WRITE_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "DROP",
    "ALTER",
    "TRUNCATE",
    "MERGE",
    "GRANT",
    "REVOKE",
    "CALL",
    "EXEC",
    "EXECUTE",
    "CREATE",
    "REPLACE",
    "UPSERT",
    "ATTACH",
    "DETACH",
    "VACUUM",
    "REINDEX",
    "COPY",
    "LOCK",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "PRAGMA",
    "SET",
];

/// Strictly enforces read-only `SELECT`-only SQL before any statement reaches a HANA/SQL source.
///
/// Rejects:
/// - Empty SQL or multi-statement batches (`;` followed by another token)
/// - Any statement not beginning with `SELECT`, `WITH`, `SHOW`, or `EXPLAIN`
/// - Any DDL/DML/privilege/procedure keyword (`INSERT`, `UPDATE`, `DELETE`, `DROP`, `ALTER`,
///   `TRUNCATE`, `MERGE`, `GRANT`, `REVOKE`, `CALL`, `CREATE`, `REPLACE`, `EXEC`, `PRAGMA`, `SET`,
///   `SELECT ... INTO`, etc.) outside quoted strings or comments.
pub fn validate_read_only_sql(sql: &str) -> SapBridgeResult<()> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens: Vec<String> = Vec::new();
    let mut saw_semicolon = false;

    while i < len {
        let b = bytes[i];
        // Whitespace
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment: -- ... \n
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut closed = false;
            while i + 1 < len {
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(SapBridgeError::Validation(
                    "unterminated SQL block comment rejected by read-only guard".into(),
                ));
            }
            continue;
        }
        // Reject any token after a trailing semicolon (stacked statements).
        if saw_semicolon {
            return Err(SapBridgeError::Validation(
                "multi-statement SQL batch rejected by read-only guard".into(),
            ));
        }
        if b == b';' {
            saw_semicolon = true;
            i += 1;
            continue;
        }
        // Single-quoted string literal ('...' with '' escapes)
        if b == b'\'' {
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(SapBridgeError::Validation(
                    "unterminated SQL string literal rejected by read-only guard".into(),
                ));
            }
            tokens.push("<STR>".to_string());
            continue;
        }
        // Double-quoted identifier ("..." with "" escapes)
        if b == b'"' {
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(SapBridgeError::Validation(
                    "unterminated SQL identifier rejected by read-only guard".into(),
                ));
            }
            tokens.push("<IDENT>".to_string());
            continue;
        }
        // Word / keyword token
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = std::str::from_utf8(&bytes[start..i])
                .unwrap_or("")
                .to_ascii_uppercase();
            tokens.push(word);
            continue;
        }
        // Punctuation / operator / number
        i += 1;
    }

    let Some(first) = tokens.first() else {
        return Err(SapBridgeError::Validation(
            "empty SQL statement rejected by read-only guard".into(),
        ));
    };

    if !matches!(first.as_str(), "SELECT" | "WITH" | "SHOW" | "EXPLAIN") {
        return Err(SapBridgeError::Validation(format!(
            "read-only SQL guard rejected non-SELECT statement starting with '{first}'"
        )));
    }

    for (idx, tok) in tokens.iter().enumerate() {
        if FORBIDDEN_WRITE_KEYWORDS.contains(&tok.as_str()) {
            return Err(SapBridgeError::Validation(format!(
                "read-only SQL guard rejected forbidden write/DDL keyword '{tok}'"
            )));
        }
        if tok == "INTO" && idx > 0 {
            return Err(SapBridgeError::Validation(
                "read-only SQL guard rejected 'SELECT ... INTO' write clause".into(),
            ));
        }
    }

    Ok(())
}

/// Dialect-agnostic read-only SAP HANA SQL source trait.
///
/// Every implementation guarantees:
/// 1. Session/connection read-only enforcement (zero writes to source database).
/// 2. Strict `SELECT`-only validation via [`validate_read_only_sql`].
/// 3. Uppercase SAP column names and stringified dialect-neutral cell values.
pub trait HanaSqlSource: Send + Sync {
    fn source_kind(&self) -> HanaSourceKind;
    fn source_label(&self) -> String;
    fn list_tables(&self) -> SapBridgeResult<Vec<String>>;
    fn describe_table(&self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>>;
    fn query_rows(&self, table: &str, mandt_filter: Option<&str>) -> SapBridgeResult<Vec<HanaRow>>;
    fn execute_read_only_sql(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>>;

    /// Counts all rows in `table` across all clients (used to report how many non-target `MANDT`
    /// rows were isolated/excluded during ingestion).
    fn count_all_rows(&self, table: &str) -> SapBridgeResult<usize> {
        Ok(self.query_rows(table, None)?.len())
    }
}

/// Finds the client isolation column (`MANDT` or `RCLNT`) in a table's column metadata.
pub fn find_client_column(cols: &[HanaColumnMeta]) -> Option<&str> {
    if let Some(c) = cols.iter().find(|c| c.name.eq_ignore_ascii_case("MANDT")) {
        return Some(c.name.as_str());
    }
    if let Some(c) = cols.iter().find(|c| c.name.eq_ignore_ascii_case("RCLNT")) {
        return Some(c.name.as_str());
    }
    None
}

fn filter_rows_by_mandt(
    rows: Vec<HanaRow>,
    client_col: Option<&str>,
    mandt_filter: Option<&str>,
) -> Vec<HanaRow> {
    let (Some(col), Some(target)) = (client_col, mandt_filter) else {
        return rows;
    };
    let target = target.trim();
    if target.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|r| {
            r.get(col)
                .map(|v| v.trim() == target)
                .unwrap_or(false)
        })
        .collect()
}

// ============================================================================
// 1. In-Memory Snapshot Source (also used by async Postgres/HTTP snapshot handoff)
// ============================================================================

/// Dialect-agnostic in-memory table snapshot implementing [`HanaSqlSource`].
#[derive(Debug, Clone)]
pub struct HanaMemorySource {
    kind: HanaSourceKind,
    label: String,
    tables: BTreeMap<String, (Vec<HanaColumnMeta>, Vec<HanaRow>)>,
}

impl HanaMemorySource {
    pub fn new(kind: HanaSourceKind, label: impl Into<String>) -> Self {
        Self {
            kind,
            label: label.into(),
            tables: BTreeMap::new(),
        }
    }

    pub fn insert_table(
        &mut self,
        table: impl Into<String>,
        columns: Vec<HanaColumnMeta>,
        rows: Vec<HanaRow>,
    ) {
        let key = table.into().trim().to_ascii_uppercase();
        let normalized_rows = rows
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|(k, v)| (k.trim().to_ascii_uppercase(), v))
                    .collect()
            })
            .collect();
        self.tables.insert(key, (columns, normalized_rows));
    }

    fn resolve_table(&self, table: &str) -> SapBridgeResult<&(Vec<HanaColumnMeta>, Vec<HanaRow>)> {
        let key = table.trim().to_ascii_uppercase();
        self.tables.get(&key).ok_or_else(|| {
            SapBridgeError::Validation(format!("HANA table '{key}' not found in {}", self.label))
        })
    }
}

impl HanaSqlSource for HanaMemorySource {
    fn source_kind(&self) -> HanaSourceKind {
        self.kind
    }

    fn source_label(&self) -> String {
        self.label.clone()
    }

    fn list_tables(&self) -> SapBridgeResult<Vec<String>> {
        Ok(self.tables.keys().cloned().collect())
    }

    fn describe_table(&self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>> {
        Ok(self.resolve_table(table)?.0.clone())
    }

    fn query_rows(&self, table: &str, mandt_filter: Option<&str>) -> SapBridgeResult<Vec<HanaRow>> {
        let (cols, rows) = self.resolve_table(table)?;
        let client_col = find_client_column(cols);
        Ok(filter_rows_by_mandt(rows.clone(), client_col, mandt_filter))
    }

    fn execute_read_only_sql(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        execute_simple_select_over_source(self, sql)
    }
}

fn execute_simple_select_over_source<S: HanaSqlSource + ?Sized>(
    source: &S,
    sql: &str,
) -> SapBridgeResult<Vec<HanaRow>> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    let upper = trimmed.to_ascii_uppercase();
    let from_pos = upper.find(" FROM ").ok_or_else(|| {
        SapBridgeError::Validation(format!(
            "unsupported SQL query for table source (expected FROM <table>): {sql}"
        ))
    })?;
    let after_from = trimmed[from_pos + 6..].trim();
    let (table_part, where_part) = if let Some(w_idx) = after_from.to_ascii_uppercase().find(" WHERE ") {
        (&after_from[..w_idx], Some(after_from[w_idx + 7..].trim()))
    } else {
        (after_from, None)
    };
    let table_raw = table_part
        .split_whitespace()
        .next()
        .unwrap_or("")
        .split('.')
        .next_back()
        .unwrap_or("")
        .trim_matches('"')
        .trim_matches('`');
    let table = validate_sql_identifier(table_raw)?;
    let mut rows = source.query_rows(&table, None)?;

    if let Some(cond) = where_part
        && let Some((lhs, rhs)) = cond.split_once('=')
    {
        let col = lhs.trim().trim_matches('"').to_ascii_uppercase();
        let val = rhs.trim().trim_matches('\'').to_string();
        rows.retain(|r| r.get(&col).map(|v| v.trim() == val).unwrap_or(false));
    }
    Ok(rows)
}

// ============================================================================
// 2. SqliteHanaMirrorSource
// ============================================================================

/// Read-only SQLite mirror of SAP HANA tables (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`).
pub struct SqliteHanaMirrorSource {
    label: String,
    conn: Mutex<Connection>,
}

impl SqliteHanaMirrorSource {
    /// Opens an existing SQLite HANA mirror database strictly read-only.
    pub fn open_read_only(path: impl AsRef<Path>) -> SapBridgeResult<Self> {
        let path_ref = path.as_ref();
        let conn = Connection::open_with_flags(
            path_ref,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| {
            SapBridgeError::Validation(format!(
                "failed to open SQLite HANA mirror '{}' read-only: {e}",
                path_ref.display()
            ))
        })?;
        conn.execute_batch("PRAGMA query_only = ON;")
            .map_err(|e| SapBridgeError::Validation(format!("PRAGMA query_only failed: {e}")))?;
        Ok(Self {
            label: format!("sqlite://{}", path_ref.display()),
            conn: Mutex::new(conn),
        })
    }

    /// Wraps an already-populated SQLite connection after locking it into `PRAGMA query_only = ON`.
    pub fn from_connection_readonly(
        conn: Connection,
        label: impl Into<String>,
    ) -> SapBridgeResult<Self> {
        conn.execute_batch("PRAGMA query_only = ON;")
            .map_err(|e| SapBridgeError::Validation(format!("PRAGMA query_only failed: {e}")))?;
        Ok(Self {
            label: label.into(),
            conn: Mutex::new(conn),
        })
    }

    /// Confirms that SQLite itself rejects write statements (`PRAGMA query_only = ON`).
    pub fn verify_connection_read_only(&self) -> SapBridgeResult<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let query_only: i64 = conn
            .query_row("PRAGMA query_only", [], |r| r.get(0))
            .map_err(|e| SapBridgeError::Validation(format!("PRAGMA query_only check failed: {e}")))?;
        if query_only != 1 {
            return Ok(false);
        }
        // Directly confirm that even a raw DDL write attempt is refused by SQLite.
        let write_attempt = conn.execute("CREATE TABLE _bomcad_ro_probe (x INTEGER)", []);
        Ok(write_attempt.is_err())
    }

    fn resolve_actual_table_name(conn: &Connection, table: &str) -> SapBridgeResult<String> {
        let safe = validate_sql_identifier(table)?;
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master \
                 WHERE type IN ('table', 'view') AND lower(name) = lower(?1) LIMIT 1",
            )
            .map_err(|e| SapBridgeError::Validation(format!("SQLite table lookup failed: {e}")))?;
        let found: Option<String> = stmt
            .query_row([&safe], |row| row.get(0))
            .ok();
        found.ok_or_else(|| {
            SapBridgeError::Validation(format!("table '{safe}' not found in SQLite HANA mirror"))
        })
    }

    fn sqlite_value_to_string(val: ValueRef<'_>) -> String {
        match val {
            ValueRef::Null => String::new(),
            ValueRef::Integer(i) => i.to_string(),
            ValueRef::Real(f) => {
                if f.fract() == 0.0 && f.abs() < 1e15 {
                    format!("{f:.0}")
                } else {
                    f.to_string()
                }
            }
            ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            ValueRef::Blob(bytes) => hex::encode(bytes),
        }
    }
}

impl HanaSqlSource for SqliteHanaMirrorSource {
    fn source_kind(&self) -> HanaSourceKind {
        HanaSourceKind::SqliteMirror
    }

    fn source_label(&self) -> String {
        self.label.clone()
    }

    fn list_tables(&self) -> SapBridgeResult<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master \
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
                 ORDER BY upper(name) ASC",
            )
            .map_err(|e| SapBridgeError::Validation(format!("SQLite list_tables failed: {e}")))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| SapBridgeError::Validation(format!("SQLite list_tables query failed: {e}")))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(
                r.map_err(|e| SapBridgeError::Validation(format!("SQLite row error: {e}")))?
                    .to_ascii_uppercase(),
            );
        }
        Ok(out)
    }

    fn describe_table(&self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let actual = Self::resolve_actual_table_name(&conn, table)?;
        let q = format!("PRAGMA table_info({})", quote_sql_ident(&actual)?);
        let mut stmt = conn
            .prepare(&q)
            .map_err(|e| SapBridgeError::Validation(format!("SQLite describe_table failed: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                let name: String = row.get(1)?;
                let dtype: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
                let notnull: i64 = row.get(3)?;
                Ok(HanaColumnMeta::new(
                    name,
                    if dtype.is_empty() { "NVARCHAR" } else { &dtype },
                    notnull == 0,
                ))
            })
            .map_err(|e| SapBridgeError::Validation(format!("SQLite pragma query failed: {e}")))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SapBridgeError::Validation(format!("SQLite col error: {e}")))?);
        }
        Ok(out)
    }

    fn query_rows(&self, table: &str, mandt_filter: Option<&str>) -> SapBridgeResult<Vec<HanaRow>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let actual = Self::resolve_actual_table_name(&conn, table)?;
        let pragma_sql = format!("PRAGMA table_info({})", quote_sql_ident(&actual)?);
        let mut col_names: Vec<String> = Vec::new();
        {
            let mut stmt = conn
                .prepare(&pragma_sql)
                .map_err(|e| SapBridgeError::Validation(format!("SQLite pragma failed: {e}")))?;
            let mapped = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| SapBridgeError::Validation(format!("SQLite pragma map failed: {e}")))?;
            for c in mapped {
                col_names.push(c.map_err(|e| SapBridgeError::Validation(e.to_string()))?);
            }
        }
        if col_names.is_empty() {
            return Ok(Vec::new());
        }

        let client_col = col_names
            .iter()
            .find(|c| c.eq_ignore_ascii_case("MANDT"))
            .or_else(|| col_names.iter().find(|c| c.eq_ignore_ascii_case("RCLNT")))
            .cloned();

        let select_cols = col_names
            .iter()
            .map(|c| quote_sql_ident(c))
            .collect::<SapBridgeResult<Vec<_>>>()?
            .join(", ");
        let table_q = quote_sql_ident(&actual)?;

        let (sql, bind_mandt) = match (client_col, mandt_filter.map(str::trim).filter(|s| !s.is_empty())) {
            (Some(c), Some(m)) => (
                format!(
                    "SELECT {select_cols} FROM {table_q} WHERE {} = ?1",
                    quote_sql_ident(&c)?
                ),
                Some(m.to_string()),
            ),
            _ => (format!("SELECT {select_cols} FROM {table_q}"), None),
        };
        validate_read_only_sql(&sql)?;

        let upper_cols: Vec<String> = col_names.iter().map(|c| c.to_ascii_uppercase()).collect();
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SapBridgeError::Validation(format!("SQLite SELECT prepare failed: {e}")))?;

        let mut out = Vec::new();
        let row_mapper = |row: &rusqlite::Row<'_>| -> rusqlite::Result<HanaRow> {
            let mut map = BTreeMap::new();
            for (idx, col) in upper_cols.iter().enumerate() {
                let val_ref = row.get_ref(idx)?;
                map.insert(col.clone(), Self::sqlite_value_to_string(val_ref));
            }
            Ok(map)
        };

        if let Some(m) = bind_mandt {
            let rows = stmt
                .query_map([m], row_mapper)
                .map_err(|e| SapBridgeError::Validation(format!("SQLite SELECT query failed: {e}")))?;
            for r in rows {
                out.push(r.map_err(|e| SapBridgeError::Validation(e.to_string()))?);
            }
        } else {
            let rows = stmt
                .query_map([], row_mapper)
                .map_err(|e| SapBridgeError::Validation(format!("SQLite SELECT query failed: {e}")))?;
            for r in rows {
                out.push(r.map_err(|e| SapBridgeError::Validation(e.to_string()))?);
            }
        }
        Ok(out)
    }

    fn execute_read_only_sql(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| SapBridgeError::Validation(format!("SQLite SQL prepare failed: {e}")))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let rows = stmt
            .query_map([], |row| {
                let mut map = BTreeMap::new();
                for (idx, col) in col_names.iter().enumerate() {
                    let val_ref = row.get_ref(idx)?;
                    map.insert(col.clone(), Self::sqlite_value_to_string(val_ref));
                }
                Ok(map)
            })
            .map_err(|e| SapBridgeError::Validation(format!("SQLite SQL execute failed: {e}")))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| SapBridgeError::Validation(e.to_string()))?);
        }
        Ok(out)
    }
}

// ============================================================================
// 3. PostgresHanaMirrorSource (#[cfg(feature = "postgres")])
// ============================================================================

#[cfg(feature = "postgres")]
type PgConn = std::pin::Pin<
    Box<
        tokio_postgres::Connection<
            tokio_postgres::Socket,
            tokio_postgres::tls::NoTlsStream,
        >,
    >,
>;

#[cfg(feature = "postgres")]
async fn drive_pg_future<F, T>(conn: &mut PgConn, fut: F) -> SapBridgeResult<T>
where
    F: std::future::Future<Output = Result<T, tokio_postgres::Error>>,
{
    use std::task::Poll;
    let mut fut = std::pin::pin!(fut);
    std::future::poll_fn(|cx| {
        if let Poll::Ready(res) = fut.as_mut().poll(cx) {
            return Poll::Ready(res.map_err(|e| {
                SapBridgeError::Validation(format!("PostgreSQL query error: {e}"))
            }));
        }
        if let Poll::Ready(conn_res) = conn.as_mut().poll(cx) {
            return match conn_res {
                Ok(()) => {
                    if let Poll::Ready(res) = fut.as_mut().poll(cx) {
                        Poll::Ready(res.map_err(|e| {
                            SapBridgeError::Validation(format!("PostgreSQL query error: {e}"))
                        }))
                    } else {
                        Poll::Ready(Err(SapBridgeError::Validation(
                            "PostgreSQL connection closed unexpectedly".into(),
                        )))
                    }
                }
                Err(e) => Poll::Ready(Err(SapBridgeError::Validation(format!(
                    "PostgreSQL connection error: {e}"
                )))),
            };
        }
        if let Poll::Ready(res) = fut.as_mut().poll(cx) {
            return Poll::Ready(res.map_err(|e| {
                SapBridgeError::Validation(format!("PostgreSQL query error: {e}"))
            }));
        }
        Poll::Pending
    })
    .await
}

#[cfg(feature = "postgres")]
pub struct PostgresHanaMirrorSource {
    schema: String,
    label: String,
    client: tokio_postgres::Client,
    conn: PgConn,
}

#[cfg(feature = "postgres")]
impl PostgresHanaMirrorSource {
    /// Connects to a PostgreSQL HANA mirror and locks the session into
    /// `SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`.
    pub async fn connect(conn_str: &str, schema: impl Into<String>) -> SapBridgeResult<Self> {
        let schema_str = validate_sql_identifier(&schema.into())?;
        let (client, connection) = tokio_postgres::connect(conn_str, tokio_postgres::NoTls)
            .await
            .map_err(|e| SapBridgeError::Validation(format!("PostgreSQL connect failed: {e}")))?;
        let mut this = Self {
            schema: schema_str.clone(),
            label: format!("postgres://schema/{schema_str}"),
            client,
            conn: Box::pin(connection),
        };
        drive_pg_future(
            &mut this.conn,
            this.client
                .batch_execute("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY"),
        )
        .await?;
        Ok(this)
    }

    /// Confirms that PostgreSQL itself enforces `default_transaction_read_only = on` and rejects
    /// write DDL/DML at the database server layer.
    pub async fn verify_session_read_only(&mut self) -> SapBridgeResult<bool> {
        let row = drive_pg_future(
            &mut self.conn,
            self.client.query_one("SHOW default_transaction_read_only", &[]),
        )
        .await?;
        let setting: String = row.get(0);
        if !setting.eq_ignore_ascii_case("on") {
            return Ok(false);
        }
        let write_res = drive_pg_future(
            &mut self.conn,
            self.client
                .batch_execute("CREATE TABLE _bomcad_pg_ro_probe (id INT)"),
        )
        .await;
        Ok(write_res.is_err())
    }

    pub async fn list_tables_async(&mut self) -> SapBridgeResult<Vec<String>> {
        let schema = self.schema.clone();
        let rows = drive_pg_future(
            &mut self.conn,
            self.client.query(
                "SELECT table_name FROM information_schema.tables \
                 WHERE lower(table_schema) = lower($1) \
                   AND table_type IN ('BASE TABLE', 'VIEW') \
                 ORDER BY upper(table_name) ASC",
                &[&schema],
            ),
        )
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| r.get::<_, String>(0).to_ascii_uppercase())
            .collect())
    }

    async fn resolve_exact_table_and_cols(
        &mut self,
        table: &str,
    ) -> SapBridgeResult<(String, String, Vec<(String, String, bool)>)> {
        let safe = validate_sql_identifier(table)?;
        let schema = self.schema.clone();
        let rows = drive_pg_future(
            &mut self.conn,
            self.client.query(
                "SELECT table_schema, table_name, column_name, data_type, is_nullable \
                 FROM information_schema.columns \
                 WHERE lower(table_schema) = lower($1) AND lower(table_name) = lower($2) \
                 ORDER BY ordinal_position ASC",
                &[&schema, &safe],
            ),
        )
        .await?;
        if rows.is_empty() {
            return Err(SapBridgeError::Validation(format!(
                "table '{safe}' not found in PostgreSQL schema '{schema}'"
            )));
        }
        let actual_schema: String = rows[0].get(0);
        let actual_table: String = rows[0].get(1);
        let cols = rows
            .into_iter()
            .map(|r| {
                let name: String = r.get(2);
                let dtype: String = r.get(3);
                let nullable: String = r.get(4);
                (name, dtype, nullable.eq_ignore_ascii_case("YES"))
            })
            .collect();
        Ok((actual_schema, actual_table, cols))
    }

    pub async fn describe_table_async(&mut self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>> {
        let (_, _, cols) = self.resolve_exact_table_and_cols(table).await?;
        Ok(cols
            .into_iter()
            .map(|(n, d, nullable)| HanaColumnMeta::new(n, d, nullable))
            .collect())
    }

    pub async fn query_rows_async(
        &mut self,
        table: &str,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<Vec<HanaRow>> {
        let (actual_schema, actual_table, cols) = self.resolve_exact_table_and_cols(table).await?;
        if cols.is_empty() {
            return Ok(Vec::new());
        }
        let client_col = cols
            .iter()
            .find(|(c, _, _)| c.eq_ignore_ascii_case("MANDT"))
            .or_else(|| cols.iter().find(|(c, _, _)| c.eq_ignore_ascii_case("RCLNT")))
            .map(|(c, _, _)| c.clone());

        let select_exprs = cols
            .iter()
            .map(|(c, _, _)| {
                let q = quote_sql_ident(c)?;
                Ok(format!("COALESCE({q}::text, '') AS {q}"))
            })
            .collect::<SapBridgeResult<Vec<_>>>()?
            .join(", ");
        let from_expr = format!(
            "{}.{}",
            quote_sql_ident(&actual_schema)?,
            quote_sql_ident(&actual_table)?
        );

        let upper_names: Vec<String> = cols.iter().map(|(c, _, _)| c.to_ascii_uppercase()).collect();

        let pg_rows = match (
            client_col,
            mandt_filter.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(c), Some(m)) => {
                let sql = format!(
                    "SELECT {select_exprs} FROM {from_expr} WHERE {}::text = $1",
                    quote_sql_ident(&c)?
                );
                validate_read_only_sql(&sql)?;
                let m_owned = m.to_string();
                drive_pg_future(&mut self.conn, self.client.query(sql.as_str(), &[&m_owned])).await?
            }
            _ => {
                let sql = format!("SELECT {select_exprs} FROM {from_expr}");
                validate_read_only_sql(&sql)?;
                drive_pg_future(&mut self.conn, self.client.query(sql.as_str(), &[])).await?
            }
        };

        let mut out = Vec::with_capacity(pg_rows.len());
        for r in pg_rows {
            let mut map = BTreeMap::new();
            for (idx, col) in upper_names.iter().enumerate() {
                let val: String = r.get(idx);
                map.insert(col.clone(), val);
            }
            out.push(map);
        }
        Ok(out)
    }

    pub async fn execute_read_only_sql_async(&mut self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        let inner = sql.trim().trim_end_matches(';');
        let wrapped = format!("SELECT row_to_json(t)::text FROM ({inner}) AS t");
        let pg_rows = drive_pg_future(&mut self.conn, self.client.query(wrapped.as_str(), &[])).await?;
        let mut out = Vec::with_capacity(pg_rows.len());
        for r in pg_rows {
            let json_str: String = r.get(0);
            let val: Value = serde_json::from_str(&json_str)?;
            out.push(json_object_to_hana_row(&val)?);
        }
        Ok(out)
    }

    /// Reads all tables from the PostgreSQL schema into a [`HanaMemorySource`] tagged as
    /// [`HanaSourceKind::PostgresMirror`], ready for [`crate::hana::ingest_hana_sandbox`].
    pub async fn snapshot_to_memory_source(
        &mut self,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<HanaMemorySource> {
        let tables = self.list_tables_async().await?;
        let mut mem = HanaMemorySource::new(HanaSourceKind::PostgresMirror, self.label.clone());
        for t in tables {
            let cols = self.describe_table_async(&t).await?;
            let rows = self.query_rows_async(&t, mandt_filter).await?;
            mem.insert_table(t, cols, rows);
        }
        Ok(mem)
    }
}

// ============================================================================
// 4. HanaHttpSqlSource (HANA Cloud / XSA SQL-over-HTTPS via reqwest + sync http:// fallback)
// ============================================================================

/// HANA Cloud / XSA SQL-over-HTTPS adapter enforcing strict read-only SQL.
///
/// Async methods use `reqwest::Client` (full HTTPS/TLS, custom auth, `wiremock`-tested).
/// The synchronous [`HanaSqlSource`] trait implementation supports `http://` endpoints directly
/// (including local gateways and `wiremock`) without requiring a nested Tokio runtime.
#[derive(Debug, Clone)]
pub struct HanaHttpSqlSource {
    base_url: String,
    schema: String,
    bearer_token: Option<String>,
    basic_auth: Option<(String, String)>,
    timeout: Duration,
    client: reqwest::Client,
}

impl HanaHttpSqlSource {
    pub fn new(base_url: impl Into<String>) -> SapBridgeResult<Self> {
        let base = base_url.into().trim().trim_end_matches('/').to_string();
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(SapBridgeError::Validation(format!(
                "HANA HTTP SQL base_url must start with http:// or https://, got '{base}'"
            )));
        }
        let timeout = Duration::from_secs(30);
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| SapBridgeError::Validation(format!("failed to build HTTP client: {e}")))?;
        Ok(Self {
            base_url: base,
            schema: "SAPHANADB".to_string(),
            bearer_token: None,
            basic_auth: None,
            timeout,
            client,
        })
    }

    pub fn with_schema(mut self, schema: impl Into<String>) -> SapBridgeResult<Self> {
        self.schema = validate_sql_identifier(&schema.into())?;
        Ok(self)
    }

    pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(token.into());
        self
    }

    pub fn with_basic_auth(mut self, user: impl Into<String>, pass: impl Into<String>) -> Self {
        self.basic_auth = Some((user.into(), pass.into()));
        self
    }

    fn sql_endpoint(&self) -> String {
        format!("{}/sql", self.base_url)
    }

    fn build_request_body(&self, sql: &str) -> Value {
        json!({
            "sql": sql,
            "read_only": true,
            "schema": self.schema,
        })
    }

    /// Executes a validated read-only SQL query against `POST {base_url}/sql` via `reqwest`.
    pub async fn execute_read_only_sql_async(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        let mut req = self
            .client
            .post(self.sql_endpoint())
            .header("X-Hana-Read-Only", "true")
            .json(&self.build_request_body(sql));
        if let Some(ref token) = self.bearer_token {
            req = req.bearer_auth(token);
        } else if let Some((ref user, ref pass)) = self.basic_auth {
            req = req.basic_auth(user, Some(pass));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| SapBridgeError::Validation(format!("HANA HTTP SQL request failed: {e}")))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| SapBridgeError::Validation(format!("HANA HTTP SQL read body failed: {e}")))?;
        if !status.is_success() {
            return Err(SapBridgeError::Validation(format!(
                "HANA HTTP SQL returned HTTP {status}: {body}"
            )));
        }
        parse_http_sql_rows(&body)
    }

    pub async fn list_tables_async(&self) -> SapBridgeResult<Vec<String>> {
        let sql = format!(
            "SELECT TABLE_NAME FROM SYS.TABLES WHERE SCHEMA_NAME = '{}' ORDER BY TABLE_NAME",
            self.schema.replace('\'', "''")
        );
        let rows = self.execute_read_only_sql_async(&sql).await?;
        let mut out = Vec::new();
        for r in rows {
            if let Some(t) = r
                .get("TABLE_NAME")
                .or_else(|| r.values().next())
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
            {
                out.push(t);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    pub async fn describe_table_async(&self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>> {
        let safe = validate_sql_identifier(table)?.to_ascii_uppercase();
        let sql = format!(
            "SELECT COLUMN_NAME, DATA_TYPE_NAME, IS_NULLABLE FROM SYS.TABLE_COLUMNS \
             WHERE SCHEMA_NAME = '{}' AND TABLE_NAME = '{}' ORDER BY POSITION",
            self.schema.replace('\'', "''"),
            safe.replace('\'', "''")
        );
        let rows = self.execute_read_only_sql_async(&sql).await?;
        let mut cols = Vec::with_capacity(rows.len());
        for r in rows {
            let name = r
                .get("COLUMN_NAME")
                .cloned()
                .unwrap_or_default();
            if name.trim().is_empty() {
                continue;
            }
            let dtype = r
                .get("DATA_TYPE_NAME")
                .cloned()
                .unwrap_or_else(|| "NVARCHAR".to_string());
            let nullable = r
                .get("IS_NULLABLE")
                .map(|v| !v.eq_ignore_ascii_case("FALSE") && v != "0")
                .unwrap_or(true);
            cols.push(HanaColumnMeta::new(name, dtype, nullable));
        }
        Ok(cols)
    }

    pub async fn query_rows_async(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<Vec<HanaRow>> {
        let safe = validate_sql_identifier(table)?.to_ascii_uppercase();
        let cols = self.describe_table_async(&safe).await.unwrap_or_default();
        let client_col = find_client_column(&cols);
        let sql = match (
            client_col,
            mandt_filter.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(c), Some(m)) => format!(
                "SELECT * FROM {}.{} WHERE {} = '{}'",
                quote_sql_ident(&self.schema)?,
                quote_sql_ident(&safe)?,
                quote_sql_ident(c)?,
                m.replace('\'', "''")
            ),
            _ => format!(
                "SELECT * FROM {}.{}",
                quote_sql_ident(&self.schema)?,
                quote_sql_ident(&safe)?
            ),
        };
        let rows = self.execute_read_only_sql_async(&sql).await?;
        Ok(filter_rows_by_mandt(rows, client_col, mandt_filter))
    }

    /// Snapshots all discovered tables over HTTPS/HTTP via `reqwest` into a [`HanaMemorySource`]
    /// tagged [`HanaSourceKind::HttpSql`].
    pub async fn snapshot_to_memory_source(
        &self,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<HanaMemorySource> {
        let tables = self.list_tables_async().await?;
        let mut mem = HanaMemorySource::new(
            HanaSourceKind::HttpSql,
            format!("{} ({})", self.base_url, self.schema),
        );
        for t in tables {
            let mut cols = self.describe_table_async(&t).await?;
            let rows = self.query_rows_async(&t, mandt_filter).await?;
            if cols.is_empty()
                && let Some(first) = rows.first()
            {
                cols = first
                    .keys()
                    .map(|k| HanaColumnMeta::new(k, "NVARCHAR", true))
                    .collect();
            }
            mem.insert_table(t, cols, rows);
        }
        Ok(mem)
    }

    fn execute_sync_http(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        let Some(rest) = self.base_url.strip_prefix("http://") else {
            return Err(SapBridgeError::Validation(
                "synchronous HanaSqlSource on https:// requires async snapshot_to_memory_source().await (using reqwest rustls-tls)".into(),
            ));
        };
        let (host_port, base_path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], rest[idx..].trim_end_matches('/')),
            None => (rest, ""),
        };
        let addr = if host_port.contains(':') {
            host_port.to_string()
        } else {
            format!("{host_port}:80")
        };
        let path = format!("{base_path}/sql");
        let payload = serde_json::to_string(&self.build_request_body(sql))?;

        let mut stream = TcpStream::connect(&addr).map_err(|e| {
            SapBridgeError::Validation(format!("HANA HTTP SQL connect to '{addr}' failed: {e}"))
        })?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));

        let mut req_text = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: {host_port}\r\n\
             Content-Type: application/json\r\n\
             X-Hana-Read-Only: true\r\n\
             Connection: close\r\n\
             Content-Length: {}\r\n",
            payload.len()
        );
        if let Some(ref token) = self.bearer_token {
            req_text.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
        req_text.push_str("\r\n");
        req_text.push_str(&payload);

        stream.write_all(req_text.as_bytes())?;
        stream.flush()?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw)?;
        let raw_str = String::from_utf8_lossy(&raw);
        let (head, body_raw) = raw_str.split_once("\r\n\r\n").ok_or_else(|| {
            SapBridgeError::Validation("malformed HTTP response from HANA HTTP SQL endpoint".into())
        })?;
        let status_line = head.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(500);
        let is_chunked = head
            .lines()
            .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
        let body = if is_chunked {
            decode_http_chunked(body_raw)
        } else {
            body_raw.to_string()
        };
        if !(200..300).contains(&status_code) {
            return Err(SapBridgeError::Validation(format!(
                "HANA HTTP SQL returned HTTP {status_code}: {body}"
            )));
        }
        parse_http_sql_rows(&body)
    }
}

fn decode_http_chunked(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((size_line, after_size)) = rest.split_once("\r\n") {
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex_part, 16) else {
            break;
        };
        if chunk_len == 0 || after_size.len() < chunk_len {
            break;
        }
        out.push_str(&after_size[..chunk_len]);
        rest = after_size[chunk_len..].strip_prefix("\r\n").unwrap_or("");
    }
    out
}

impl HanaSqlSource for HanaHttpSqlSource {
    fn source_kind(&self) -> HanaSourceKind {
        HanaSourceKind::HttpSql
    }

    fn source_label(&self) -> String {
        format!("{} ({})", self.base_url, self.schema)
    }

    fn list_tables(&self) -> SapBridgeResult<Vec<String>> {
        let sql = format!(
            "SELECT TABLE_NAME FROM SYS.TABLES WHERE SCHEMA_NAME = '{}' ORDER BY TABLE_NAME",
            self.schema.replace('\'', "''")
        );
        let rows = self.execute_sync_http(&sql)?;
        let mut out = Vec::new();
        for r in rows {
            if let Some(t) = r
                .get("TABLE_NAME")
                .or_else(|| r.values().next())
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
            {
                out.push(t);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn describe_table(&self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>> {
        let safe = validate_sql_identifier(table)?.to_ascii_uppercase();
        let sql = format!(
            "SELECT COLUMN_NAME, DATA_TYPE_NAME, IS_NULLABLE FROM SYS.TABLE_COLUMNS \
             WHERE SCHEMA_NAME = '{}' AND TABLE_NAME = '{}' ORDER BY POSITION",
            self.schema.replace('\'', "''"),
            safe.replace('\'', "''")
        );
        let rows = self.execute_sync_http(&sql)?;
        let mut cols = Vec::with_capacity(rows.len());
        for r in rows {
            let name = r.get("COLUMN_NAME").cloned().unwrap_or_default();
            if name.trim().is_empty() {
                continue;
            }
            let dtype = r
                .get("DATA_TYPE_NAME")
                .cloned()
                .unwrap_or_else(|| "NVARCHAR".to_string());
            let nullable = r
                .get("IS_NULLABLE")
                .map(|v| !v.eq_ignore_ascii_case("FALSE") && v != "0")
                .unwrap_or(true);
            cols.push(HanaColumnMeta::new(name, dtype, nullable));
        }
        Ok(cols)
    }

    fn query_rows(&self, table: &str, mandt_filter: Option<&str>) -> SapBridgeResult<Vec<HanaRow>> {
        let safe = validate_sql_identifier(table)?.to_ascii_uppercase();
        let cols = self.describe_table(&safe).unwrap_or_default();
        let client_col = find_client_column(&cols);
        let sql = match (
            client_col,
            mandt_filter.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(c), Some(m)) => format!(
                "SELECT * FROM {}.{} WHERE {} = '{}'",
                quote_sql_ident(&self.schema)?,
                quote_sql_ident(&safe)?,
                quote_sql_ident(c)?,
                m.replace('\'', "''")
            ),
            _ => format!(
                "SELECT * FROM {}.{}",
                quote_sql_ident(&self.schema)?,
                quote_sql_ident(&safe)?
            ),
        };
        let rows = self.execute_sync_http(&sql)?;
        Ok(filter_rows_by_mandt(rows, client_col, mandt_filter))
    }

    fn execute_read_only_sql(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        self.execute_sync_http(sql)
    }
}

fn json_scalar_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn json_object_to_hana_row(val: &Value) -> SapBridgeResult<HanaRow> {
    let obj = val.as_object().ok_or_else(|| {
        SapBridgeError::Validation("expected JSON object row from HANA SQL response".into())
    })?;
    let mut row = BTreeMap::new();
    for (k, v) in obj {
        row.insert(k.trim().to_ascii_uppercase(), json_scalar_to_string(v));
    }
    Ok(row)
}

fn parse_http_sql_rows(body: &str) -> SapBridgeResult<Vec<HanaRow>> {
    let parsed: Value = serde_json::from_str(body)?;
    if let Some(arr) = parsed.as_array() {
        return arr.iter().map(json_object_to_hana_row).collect();
    }
    let cols: Option<Vec<String>> = parsed.get("columns").and_then(Value::as_array).map(|c| {
        c.iter()
            .map(|v| {
                v.as_str()
                    .or_else(|| v.get("name").and_then(Value::as_str))
                    .unwrap_or("")
                    .trim()
                    .to_ascii_uppercase()
            })
            .collect()
    });
    let rows_val = parsed
        .get("rows")
        .or_else(|| parsed.get("results"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            SapBridgeError::Validation(
                "HANA HTTP SQL JSON payload missing 'rows' array".into(),
            )
        })?;
    let mut out = Vec::with_capacity(rows_val.len());
    for item in rows_val {
        if item.is_object() {
            out.push(json_object_to_hana_row(item)?);
        } else if let (Some(cells), Some(col_names)) = (item.as_array(), cols.as_ref()) {
            let mut map = BTreeMap::new();
            for (idx, col) in col_names.iter().enumerate() {
                if col.is_empty() {
                    continue;
                }
                let val = cells.get(idx).map(json_scalar_to_string).unwrap_or_default();
                map.insert(col.clone(), val);
            }
            out.push(map);
        }
    }
    Ok(out)
}

// ============================================================================
// 5. HanaCsvExportDirSource (SAP HANA EXPORT "SAPHANADB"."*" AS CSV)
// ============================================================================

/// Read-only adapter for SAP HANA `EXPORT "SAPHANADB"."*" AS CSV` export directories.
///
/// Supports flat `<TABLE>.csv` files, `<TABLE>/data.csv` directories, and HANA's native
/// `index/<SCHEMA>/<TABLE>/data.csv` layout, plus optional `DD03L.csv` dictionary enrichment.
#[derive(Debug, Clone)]
pub struct HanaCsvExportDirSource {
    root_dir: PathBuf,
    table_files: BTreeMap<String, PathBuf>,
    dd03l_types: BTreeMap<(String, String), String>,
}

impl HanaCsvExportDirSource {
    pub fn open(dir: impl AsRef<Path>) -> SapBridgeResult<Self> {
        let root = dir.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(SapBridgeError::Validation(format!(
                "HANA CSV export directory does not exist: '{}'",
                root.display()
            )));
        }

        let mut table_files: BTreeMap<String, PathBuf> = BTreeMap::new();
        Self::scan_dir(&root, &mut table_files)?;

        // Optional DD03L.csv SAP dictionary data-type enrichment.
        let mut dd03l_types: BTreeMap<(String, String), String> = BTreeMap::new();
        if let Some(dd_path) = table_files.get("DD03L") {
            let (_, dd_rows) = Self::read_csv_file(dd_path)?;
            for row in dd_rows {
                let tab = row
                    .get("TABNAME")
                    .map(|s| s.trim().to_ascii_uppercase())
                    .unwrap_or_default();
                let fld = row
                    .get("FIELDNAME")
                    .map(|s| s.trim().to_ascii_uppercase())
                    .unwrap_or_default();
                let dtype = row
                    .get("DATATYPE")
                    .or_else(|| row.get("INTTYPE"))
                    .map(|s| s.trim().to_ascii_uppercase())
                    .unwrap_or_default();
                if !tab.is_empty() && !fld.is_empty() && !dtype.is_empty() {
                    dd03l_types.insert((tab, fld), dtype);
                }
            }
        }

        Ok(Self {
            root_dir: root,
            table_files,
            dd03l_types,
        })
    }

    fn scan_dir(dir: &Path, out: &mut BTreeMap<String, PathBuf>) -> SapBridgeResult<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() {
                let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if ext.eq_ignore_ascii_case("csv") {
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if stem.eq_ignore_ascii_case("data") {
                        if let Some(parent_name) = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                        {
                            out.insert(parent_name.trim().to_ascii_uppercase(), path);
                        }
                    } else {
                        out.insert(stem.trim().to_ascii_uppercase(), path);
                    }
                }
            } else if path.is_dir() {
                let data_csv = path.join("data.csv");
                if data_csv.is_file() {
                    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                        out.insert(name.trim().to_ascii_uppercase(), data_csv);
                    }
                } else {
                    // Support HANA's `index/<SCHEMA>/<TABLE>/data.csv` nesting up to reasonable depth.
                    let fname = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    if !fname.starts_with('.') {
                        Self::scan_dir(&path, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn read_csv_file(path: &Path) -> SapBridgeResult<(Vec<String>, Vec<HanaRow>)> {
        // Detect delimiter (',' or ';') cleanly while handling UTF-8 BOM.
        let first_line = {
            let file = File::open(path)?;
            let mut reader = BufReader::new(file);
            let mut line = String::new();
            let _ = reader.read_line(&mut line)?;
            line
        };
        let delimiter = if first_line.contains(';') && !first_line.contains(',') {
            b';'
        } else {
            b','
        };
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .flexible(true)
            .from_path(path)?;
        let headers: Vec<String> = rdr
            .headers()?
            .iter()
            .map(|h| {
                h.trim_start_matches('\u{feff}')
                    .trim()
                    .to_ascii_uppercase()
            })
            .collect();
        let mut rows = Vec::new();
        for rec in rdr.records() {
            let rec = rec?;
            let mut map = BTreeMap::new();
            for (idx, h) in headers.iter().enumerate() {
                if h.is_empty() {
                    continue;
                }
                let val = rec.get(idx).unwrap_or("").trim().to_string();
                map.insert(h.clone(), val);
            }
            if !map.is_empty() {
                rows.push(map);
            }
        }
        Ok((headers, rows))
    }
}

impl HanaSqlSource for HanaCsvExportDirSource {
    fn source_kind(&self) -> HanaSourceKind {
        HanaSourceKind::CsvExportDir
    }

    fn source_label(&self) -> String {
        format!("csv-dir://{}", self.root_dir.display())
    }

    fn list_tables(&self) -> SapBridgeResult<Vec<String>> {
        let unique: BTreeSet<String> = self.table_files.keys().cloned().collect();
        Ok(unique.into_iter().collect())
    }

    fn describe_table(&self, table: &str) -> SapBridgeResult<Vec<HanaColumnMeta>> {
        let key = table.trim().to_ascii_uppercase();
        let path = self.table_files.get(&key).ok_or_else(|| {
            SapBridgeError::Validation(format!(
                "table '{key}' not found in HANA CSV export dir '{}'",
                self.root_dir.display()
            ))
        })?;
        let (headers, _) = Self::read_csv_file(path)?;
        Ok(headers
            .into_iter()
            .filter(|h| !h.is_empty())
            .map(|h| {
                let dtype = self
                    .dd03l_types
                    .get(&(key.clone(), h.clone()))
                    .cloned()
                    .unwrap_or_else(|| "NVARCHAR".to_string());
                HanaColumnMeta::new(h, dtype, true)
            })
            .collect())
    }

    fn query_rows(&self, table: &str, mandt_filter: Option<&str>) -> SapBridgeResult<Vec<HanaRow>> {
        let key = table.trim().to_ascii_uppercase();
        let path = self.table_files.get(&key).ok_or_else(|| {
            SapBridgeError::Validation(format!(
                "table '{key}' not found in HANA CSV export dir '{}'",
                self.root_dir.display()
            ))
        })?;
        let (headers, rows) = Self::read_csv_file(path)?;
        let cols: Vec<HanaColumnMeta> = headers
            .into_iter()
            .map(|h| HanaColumnMeta::new(h, "NVARCHAR", true))
            .collect();
        let client_col = find_client_column(&cols);
        Ok(filter_rows_by_mandt(rows, client_col, mandt_filter))
    }

    fn execute_read_only_sql(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        execute_simple_select_over_source(self, sql)
    }
}
