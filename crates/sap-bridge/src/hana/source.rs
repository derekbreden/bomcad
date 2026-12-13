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

/// Default chunk size for streaming table reads via [`HanaSqlSource::query_rows_chunked`].
pub const DEFAULT_HANA_CHUNK_SIZE: usize = 5_000;

/// Strips an optional `SCHEMA.` prefix and identifier quotes from a raw SAP table name and returns
/// the canonical uppercase SAP table name (e.g., `"SAPHANADB.ACDOCA"` -> `"ACDOCA"`).
pub fn normalize_sap_table_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let bare = trimmed.rsplit('.').next().unwrap_or(trimmed);
    bare.trim()
        .trim_matches('"')
        .trim_matches('`')
        .trim_matches('[')
        .trim_matches(']')
        .trim()
        .to_ascii_uppercase()
}

fn is_valid_sql_ident_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 128
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '/')
}

/// Splits an optionally schema-qualified SQL table reference (`"SAPHANADB.ACDOCA"` or `"ACDOCA"`)
/// into validated `(Option<schema>, table)` segments.
pub fn split_schema_and_table(raw: &str) -> SapBridgeResult<(Option<String>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 257 {
        return Err(SapBridgeError::Validation(format!(
            "invalid SQL table identifier length: '{trimmed}'"
        )));
    }
    if let Some((schema_raw, table_raw)) = trimmed.split_once('.') {
        if table_raw.contains('.') {
            return Err(SapBridgeError::Validation(format!(
                "unsafe SQL identifier with multiple dots rejected: '{trimmed}'"
            )));
        }
        let schema = schema_raw.trim().trim_matches('"');
        let table = table_raw.trim().trim_matches('"');
        if !is_valid_sql_ident_segment(schema) || !is_valid_sql_ident_segment(table) {
            return Err(SapBridgeError::Validation(format!(
                "unsafe qualified SQL identifier rejected: '{trimmed}'"
            )));
        }
        Ok((Some(schema.to_string()), table.to_string()))
    } else {
        let table = trimmed.trim_matches('"');
        if !is_valid_sql_ident_segment(table) {
            return Err(SapBridgeError::Validation(format!(
                "unsafe SQL identifier rejected: '{trimmed}'"
            )));
        }
        Ok((None, table.to_string()))
    }
}

/// Returns `true` when an SAP table name is a customer custom table (`Z*` or `Y*`),
/// after stripping any optional `SCHEMA.` prefix.
pub fn is_custom_z_table(table: &str) -> bool {
    let upper = normalize_sap_table_name(table);
    upper.starts_with('Z') || upper.starts_with('Y')
}

/// Validates a SQL table, schema, or column identifier (supporting optional `SCHEMA.TABLE`
/// qualification such as `SAPHANADB.ACDOCA`) before quoting it into a dialect query.
pub fn validate_sql_identifier(ident: &str) -> SapBridgeResult<String> {
    let (schema_opt, table) = split_schema_and_table(ident)?;
    Ok(match schema_opt {
        Some(schema) => format!("{schema}.{table}"),
        None => table,
    })
}

fn quote_sql_ident(ident: &str) -> SapBridgeResult<String> {
    let safe = validate_sql_identifier(ident)?;
    Ok(format!("\"{}\"", safe.replace('"', "\"\"")))
}

fn quote_single_ident(ident: &str) -> SapBridgeResult<String> {
    let trimmed = ident.trim();
    if !is_valid_sql_ident_segment(trimmed) {
        return Err(SapBridgeError::Validation(format!(
            "unsafe SQL identifier rejected: '{trimmed}'"
        )));
    }
    Ok(format!("\"{}\"", trimmed.replace('"', "\"\"")))
}

fn find_fiscal_year_column(cols: &[HanaColumnMeta]) -> Option<&str> {
    for candidate in ["GJAHR", "MJAHR", "BDATJ"] {
        if let Some(c) = cols.iter().find(|c| c.name.eq_ignore_ascii_case(candidate)) {
            return Some(c.name.as_str());
        }
    }
    None
}

fn row_matches_fiscal_year_from(row: &HanaRow, fy_col: Option<&str>, fiscal_year_from: Option<i32>) -> bool {
    let Some(min_fy) = fiscal_year_from else {
        return true;
    };
    if let Some(col) = fy_col
        && let Some(raw) = row.get(col)
    {
        let trimmed = raw.trim();
        if let Ok(year) = trimmed.parse::<i32>() {
            return year >= min_fy;
        }
    }
    if let Some(budat) = row.get("BUDAT").or_else(|| row.get("UDATE")) {
        let trimmed = budat.trim();
        let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).take(4).collect();
        if digits.len() == 4
            && let Ok(year) = digits.parse::<i32>()
        {
            return year >= min_fy;
        }
    }
    true
}

fn encode_base64_basic(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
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

    /// Computes exact per-client excluded row counts (`WHERE {client_col} <> target_mandt GROUP BY {client_col}`)
    /// without materializing non-matching client rows in memory.
    fn excluded_client_counts(
        &self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        if target.is_empty() {
            return Ok(BTreeMap::new());
        }
        let cols = self.describe_table(table)?;
        let Some(client_col) = find_client_column(&cols) else {
            return Ok(BTreeMap::new());
        };
        let mut counts = BTreeMap::new();
        for row in self.query_rows(table, None)? {
            let val = row.get(client_col).map(|s| s.trim()).unwrap_or("");
            if val != target {
                *counts.entry(val.to_string()).or_insert(0) += 1;
            }
        }
        Ok(counts)
    }

    /// Streams rows from `table` in chunks of at most `chunk_size` rows, pushing `mandt_filter`
    /// down to the underlying SQL engine where supported. Returns total rows yielded.
    fn query_rows_chunked(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        let batch_cap = chunk_size.max(1);
        let rows = self.query_rows(table, mandt_filter)?;
        let total = rows.len();
        let mut iter = rows.into_iter();
        loop {
            let batch: Vec<HanaRow> = iter.by_ref().take(batch_cap).collect();
            if batch.is_empty() {
                break;
            }
            visitor(batch)?;
        }
        Ok(total)
    }

    /// Streams rows from `table` in chunks with both `MANDT`/`RCLNT` pushdown AND optional
    /// `fiscal_year_from` (`GJAHR`/`MJAHR`/`BDATJ` >= year) pushdown.
    fn query_rows_chunked_filtered(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        if fiscal_year_from.is_none() {
            return self.query_rows_chunked(table, mandt_filter, chunk_size, visitor);
        }
        let cols = self.describe_table(table)?;
        let fy_col = find_fiscal_year_column(&cols).map(ToOwned::to_owned);
        let mut yielded = 0usize;
        self.query_rows_chunked(table, mandt_filter, chunk_size, &mut |batch| {
            let filtered: Vec<HanaRow> = batch
                .into_iter()
                .filter(|r| row_matches_fiscal_year_from(r, fy_col.as_deref(), fiscal_year_from))
                .collect();
            if !filtered.is_empty() {
                yielded += filtered.len();
                visitor(filtered)?;
            }
            Ok(())
        })?;
        Ok(yielded)
    }
}

/// Finds the SAP client isolation column (`MANDT`, `RCLNT`, `CLIENT`, or `MANDANT`)
/// in a table's column metadata.
pub fn find_client_column(cols: &[HanaColumnMeta]) -> Option<&str> {
    for candidate in ["MANDT", "RCLNT", "CLIENT", "MANDANT"] {
        if let Some(c) = cols.iter().find(|c| c.name.eq_ignore_ascii_case(candidate)) {
            return Some(c.name.as_str());
        }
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
    /// Optional server-side excluded-client counts captured during pre-filtered snapshots
    /// (`PostgresHanaMirrorSource` / `HanaHttpSqlSource`), keyed by canonical uppercase table name.
    pre_excluded_counts: BTreeMap<String, BTreeMap<String, usize>>,
}

impl HanaMemorySource {
    pub fn new(kind: HanaSourceKind, label: impl Into<String>) -> Self {
        Self {
            kind,
            label: label.into(),
            tables: BTreeMap::new(),
            pre_excluded_counts: BTreeMap::new(),
        }
    }

    pub fn insert_table(
        &mut self,
        table: impl Into<String>,
        columns: Vec<HanaColumnMeta>,
        rows: Vec<HanaRow>,
    ) {
        let key = normalize_sap_table_name(&table.into());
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

    /// Attaches server-side `GROUP BY` excluded-client counts for `table` when the snapshot was
    /// already filtered by `WHERE MANDT = ?` at the remote database.
    pub fn set_excluded_client_counts(
        &mut self,
        table: impl Into<String>,
        counts: BTreeMap<String, usize>,
    ) {
        let key = normalize_sap_table_name(&table.into());
        if !counts.is_empty() {
            self.pre_excluded_counts.insert(key, counts);
        }
    }

    fn resolve_table(&self, table: &str) -> SapBridgeResult<&(Vec<HanaColumnMeta>, Vec<HanaRow>)> {
        let exact = table.trim().to_ascii_uppercase();
        if let Some(found) = self.tables.get(&exact) {
            return Ok(found);
        }
        let canonical = normalize_sap_table_name(table);
        self.tables.get(&canonical).ok_or_else(|| {
            SapBridgeError::Validation(format!(
                "HANA table '{canonical}' not found in {}",
                self.label
            ))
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

    fn count_all_rows(&self, table: &str) -> SapBridgeResult<usize> {
        let canonical = normalize_sap_table_name(table);
        let (_, rows) = self.resolve_table(table)?;
        let pre_excluded: usize = self
            .pre_excluded_counts
            .get(&canonical)
            .map(|m| m.values().sum())
            .unwrap_or(0);
        Ok(rows.len() + pre_excluded)
    }

    fn excluded_client_counts(
        &self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        let canonical = normalize_sap_table_name(table);
        let mut counts = self
            .pre_excluded_counts
            .get(&canonical)
            .cloned()
            .unwrap_or_default();
        if target.is_empty() {
            return Ok(counts);
        }
        let (cols, rows) = self.resolve_table(table)?;
        if let Some(client_col) = find_client_column(cols) {
            for r in rows {
                let val = r.get(client_col).map(|s| s.trim()).unwrap_or("");
                if val != target {
                    *counts.entry(val.to_string()).or_insert(0) += 1;
                }
            }
        }
        Ok(counts)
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
        let bare = normalize_sap_table_name(&safe);
        let suffix_pat = format!("%.{}", bare.to_ascii_lowercase());
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master \
                 WHERE type IN ('table', 'view') \
                   AND (lower(name) = lower(?1) OR lower(name) = lower(?2) OR lower(name) LIKE ?3) \
                 ORDER BY CASE \
                     WHEN lower(name) = lower(?1) THEN 0 \
                     WHEN lower(name) = lower(?2) THEN 1 \
                     ELSE 2 END \
                 LIMIT 1",
            )
            .map_err(|e| SapBridgeError::Validation(format!("SQLite table lookup failed: {e}")))?;
        let found: Option<String> = stmt
            .query_row(rusqlite::params![&safe, &bare, &suffix_pat], |row| row.get(0))
            .ok();
        found.ok_or_else(|| {
            SapBridgeError::Validation(format!("table '{safe}' not found in SQLite HANA mirror"))
        })
    }

    fn read_table_column_names(conn: &Connection, actual: &str) -> SapBridgeResult<Vec<String>> {
        let pragma_sql = format!("PRAGMA table_info({})", quote_sql_ident(actual)?);
        let mut col_names = Vec::new();
        let mut stmt = conn
            .prepare(&pragma_sql)
            .map_err(|e| SapBridgeError::Validation(format!("SQLite pragma failed: {e}")))?;
        let mapped = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| SapBridgeError::Validation(format!("SQLite pragma map failed: {e}")))?;
        for c in mapped {
            col_names.push(c.map_err(|e| SapBridgeError::Validation(e.to_string()))?);
        }
        Ok(col_names)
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
        let mut out = Vec::new();
        self.query_rows_chunked(table, mandt_filter, DEFAULT_HANA_CHUNK_SIZE, &mut |batch| {
            out.extend(batch);
            Ok(())
        })?;
        Ok(out)
    }

    fn count_all_rows(&self, table: &str) -> SapBridgeResult<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let actual = Self::resolve_actual_table_name(&conn, table)?;
        let sql = format!("SELECT COUNT(*) FROM {}", quote_sql_ident(&actual)?);
        validate_read_only_sql(&sql)?;
        let cnt: i64 = conn
            .query_row(&sql, [], |r| r.get(0))
            .map_err(|e| SapBridgeError::Validation(format!("SQLite COUNT(*) failed: {e}")))?;
        Ok(cnt.max(0) as usize)
    }

    fn excluded_client_counts(
        &self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        if target.is_empty() {
            return Ok(BTreeMap::new());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let actual = Self::resolve_actual_table_name(&conn, table)?;
        let col_names = Self::read_table_column_names(&conn, &actual)?;
        let client_col = col_names
            .iter()
            .find(|c| c.eq_ignore_ascii_case("MANDT"))
            .or_else(|| col_names.iter().find(|c| c.eq_ignore_ascii_case("RCLNT")))
            .cloned();
        let Some(c) = client_col else {
            return Ok(BTreeMap::new());
        };
        let col_q = quote_single_ident(&c)?;
        let table_q = quote_sql_ident(&actual)?;
        let sql = format!(
            "SELECT TRIM(CAST({col_q} AS TEXT)), COUNT(*) FROM {table_q} \
             WHERE TRIM(CAST({col_q} AS TEXT)) <> ?1 GROUP BY TRIM(CAST({col_q} AS TEXT))"
        );
        validate_read_only_sql(&sql)?;
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SapBridgeError::Validation(format!("SQLite excluded client query failed: {e}")))?;
        let rows = stmt
            .query_map([target], |r| {
                let client: Option<String> = r.get(0)?;
                let cnt: i64 = r.get(1)?;
                Ok((client.unwrap_or_default(), cnt.max(0) as usize))
            })
            .map_err(|e| SapBridgeError::Validation(format!("SQLite excluded client map failed: {e}")))?;
        let mut out = BTreeMap::new();
        for r in rows {
            let (client, cnt) = r.map_err(|e| SapBridgeError::Validation(e.to_string()))?;
            if cnt > 0 {
                *out.entry(client).or_insert(0) += cnt;
            }
        }
        Ok(out)
    }

    fn query_rows_chunked(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        self.query_rows_chunked_filtered(table, mandt_filter, None, chunk_size, visitor)
    }

    fn query_rows_chunked_filtered(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        let batch_cap = chunk_size.max(1);
        let conn = self
            .conn
            .lock()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite mutex poisoned: {e}")))?;
        let actual = Self::resolve_actual_table_name(&conn, table)?;
        let col_names = Self::read_table_column_names(&conn, &actual)?;
        if col_names.is_empty() {
            return Ok(0);
        }

        let client_col = col_names
            .iter()
            .find(|c| c.eq_ignore_ascii_case("MANDT"))
            .or_else(|| col_names.iter().find(|c| c.eq_ignore_ascii_case("RCLNT")))
            .cloned();
        let fy_col = ["GJAHR", "MJAHR", "BDATJ"].iter().find_map(|cand| {
            col_names
                .iter()
                .find(|c| c.eq_ignore_ascii_case(cand))
                .cloned()
        });

        let select_cols = col_names
            .iter()
            .map(|c| quote_single_ident(c))
            .collect::<SapBridgeResult<Vec<_>>>()?
            .join(", ");
        let table_q = quote_sql_ident(&actual)?;

        let mut clauses: Vec<String> = Vec::new();
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();

        if let (Some(c), Some(m)) = (
            client_col,
            mandt_filter.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            let idx = bind_vals.len() + 1;
            clauses.push(format!("TRIM(CAST({} AS TEXT)) = ?{idx}", quote_single_ident(&c)?));
            bind_vals.push(rusqlite::types::Value::Text(m.to_string()));
        }
        if let (Some(fc), Some(min_fy)) = (&fy_col, fiscal_year_from) {
            let idx = bind_vals.len() + 1;
            clauses.push(format!(
                "(TRIM(CAST({0} AS TEXT)) = '' OR CAST({0} AS INTEGER) >= ?{idx})",
                quote_single_ident(fc)?
            ));
            bind_vals.push(rusqlite::types::Value::Integer(i64::from(min_fy)));
        }

        let sql = if clauses.is_empty() {
            format!("SELECT {select_cols} FROM {table_q}")
        } else {
            format!("SELECT {select_cols} FROM {table_q} WHERE {}", clauses.join(" AND "))
        };
        validate_read_only_sql(&sql)?;

        let upper_cols: Vec<String> = col_names.iter().map(|c| c.to_ascii_uppercase()).collect();
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| SapBridgeError::Validation(format!("SQLite SELECT prepare failed: {e}")))?;

        let mut rows = stmt
            .query(rusqlite::params_from_iter(bind_vals))
            .map_err(|e| SapBridgeError::Validation(format!("SQLite SELECT query failed: {e}")))?;

        let mut total = 0usize;
        let mut batch = Vec::with_capacity(batch_cap.min(4096));
        while let Some(row) = rows
            .next()
            .map_err(|e| SapBridgeError::Validation(format!("SQLite cursor step failed: {e}")))?
        {
            let mut map = BTreeMap::new();
            for (idx, col) in upper_cols.iter().enumerate() {
                let val_ref = row
                    .get_ref(idx)
                    .map_err(|e| SapBridgeError::Validation(e.to_string()))?;
                map.insert(col.clone(), Self::sqlite_value_to_string(val_ref));
            }
            if fiscal_year_from.is_some()
                && fy_col.is_none()
                && !row_matches_fiscal_year_from(&map, None, fiscal_year_from)
            {
                continue;
            }
            batch.push(map);
            total += 1;
            if batch.len() >= batch_cap {
                let flush = std::mem::replace(&mut batch, Vec::with_capacity(batch_cap.min(4096)));
                visitor(flush)?;
            }
        }
        if !batch.is_empty() {
            visitor(batch)?;
        }
        Ok(total)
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
        let (schema_override, table_only) = split_schema_and_table(table)?;
        let schema = schema_override.unwrap_or_else(|| self.schema.clone());
        let rows = drive_pg_future(
            &mut self.conn,
            self.client.query(
                "SELECT table_schema, table_name, column_name, data_type, is_nullable \
                 FROM information_schema.columns \
                 WHERE lower(table_schema) = lower($1) AND lower(table_name) = lower($2) \
                 ORDER BY ordinal_position ASC",
                &[&schema, &table_only],
            ),
        )
        .await?;
        if rows.is_empty() {
            return Err(SapBridgeError::Validation(format!(
                "table '{table_only}' not found in PostgreSQL schema '{schema}'"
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

    /// Computes exact server-side per-client excluded row counts (`GROUP BY {client_col}`)
    /// without transferring excluded client rows over the network.
    pub async fn excluded_client_counts_async(
        &mut self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        if target.is_empty() {
            return Ok(BTreeMap::new());
        }
        let (actual_schema, actual_table, cols) = self.resolve_exact_table_and_cols(table).await?;
        let client_col = cols
            .iter()
            .find(|(c, _, _)| c.eq_ignore_ascii_case("MANDT"))
            .or_else(|| cols.iter().find(|(c, _, _)| c.eq_ignore_ascii_case("RCLNT")))
            .map(|(c, _, _)| c.clone());
        let Some(c) = client_col else {
            return Ok(BTreeMap::new());
        };
        let from_expr = format!(
            "{}.{}",
            quote_single_ident(&actual_schema)?,
            quote_single_ident(&actual_table)?
        );
        let col_q = quote_single_ident(&c)?;
        let sql = format!(
            "SELECT TRIM(COALESCE({col_q}::text, '')), COUNT(*)::bigint FROM {from_expr} \
             WHERE TRIM(COALESCE({col_q}::text, '')) <> $1 GROUP BY 1"
        );
        validate_read_only_sql(&sql)?;
        let target_owned = target.to_string();
        let pg_rows = drive_pg_future(
            &mut self.conn,
            self.client.query(sql.as_str(), &[&target_owned]),
        )
        .await?;
        let mut out = BTreeMap::new();
        for r in pg_rows {
            let client: String = r.get(0);
            let cnt: i64 = r.get(1);
            if cnt > 0 {
                *out.entry(client).or_insert(0) += cnt as usize;
            }
        }
        Ok(out)
    }

    pub async fn query_rows_async(
        &mut self,
        table: &str,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<Vec<HanaRow>> {
        self.query_rows_paginated_async(table, mandt_filter, None, DEFAULT_HANA_CHUNK_SIZE)
            .await
    }

    pub async fn query_rows_paginated_async(
        &mut self,
        table: &str,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        page_size: usize,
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
        let fy_col = ["GJAHR", "MJAHR", "BDATJ"].iter().find_map(|cand| {
            cols.iter()
                .find(|(c, _, _)| c.eq_ignore_ascii_case(cand))
                .map(|(c, _, _)| c.clone())
        });

        let select_exprs = cols
            .iter()
            .map(|(c, _, _)| {
                let q = quote_single_ident(c)?;
                Ok(format!("COALESCE({q}::text, '') AS {q}"))
            })
            .collect::<SapBridgeResult<Vec<_>>>()?
            .join(", ");
        let from_expr = format!(
            "{}.{}",
            quote_single_ident(&actual_schema)?,
            quote_single_ident(&actual_table)?
        );
        let upper_names: Vec<String> = cols.iter().map(|(c, _, _)| c.to_ascii_uppercase()).collect();
        let limit_i64 = page_size.max(1) as i64;
        let mut offset_i64 = 0_i64;
        let mut out = Vec::new();

        let mandt_clean = mandt_filter.map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let mut where_parts: Vec<String> = Vec::new();
        if let (Some(c), Some(_)) = (&client_col, &mandt_clean) {
            where_parts.push(format!("TRIM(COALESCE({}::text, '')) = $1", quote_single_ident(c)?));
        }
        if let (Some(fc), Some(min_fy)) = (&fy_col, fiscal_year_from) {
            where_parts.push(format!(
                "(TRIM(COALESCE({0}::text, '')) = '' OR (TRIM({0}::text) ~ '^[0-9]+$' AND TRIM({0}::text)::integer >= {min_fy}))",
                quote_single_ident(fc)?
            ));
        }
        let where_clause = if where_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_parts.join(" AND "))
        };

        loop {
            let sql = format!(
                "SELECT {select_exprs} FROM {from_expr}{where_clause} LIMIT {limit_i64} OFFSET {offset_i64}"
            );
            validate_read_only_sql(&sql)?;
            let pg_rows = if let Some(ref m) = mandt_clean {
                if client_col.is_some() {
                    drive_pg_future(&mut self.conn, self.client.query(sql.as_str(), &[m])).await?
                } else {
                    drive_pg_future(&mut self.conn, self.client.query(sql.as_str(), &[])).await?
                }
            } else {
                drive_pg_future(&mut self.conn, self.client.query(sql.as_str(), &[])).await?
            };

            let fetched = pg_rows.len();
            for r in pg_rows {
                let mut map = BTreeMap::new();
                for (idx, col) in upper_names.iter().enumerate() {
                    let val: String = r.get(idx);
                    map.insert(col.clone(), val);
                }
                if fiscal_year_from.is_some()
                    && fy_col.is_none()
                    && !row_matches_fiscal_year_from(&map, None, fiscal_year_from)
                {
                    continue;
                }
                out.push(map);
            }
            if (fetched as i64) < limit_i64 {
                break;
            }
            offset_i64 += limit_i64;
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
    /// [`HanaSourceKind::PostgresMirror`], pushing `WHERE MANDT = ?` down to SQL AND recording
    /// exact server-side `GROUP BY` excluded-client counts when `mandt_filter` is provided.
    pub async fn snapshot_to_memory_source(
        &mut self,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<HanaMemorySource> {
        self.snapshot_to_memory_source_with_options(mandt_filter, None, None, None, false)
            .await
    }

    /// Production snapshot helper supporting `MANDT` pushdown, `fiscal_year_from` pushdown,
    /// allowlist/denylist, and fail-closed GDPR table filtering BEFORE transferring rows.
    pub async fn snapshot_to_memory_source_with_options(
        &mut self,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        table_allowlist: Option<&BTreeSet<String>>,
        table_denylist: Option<&BTreeSet<String>>,
        allow_gdpr_sensitive_tables: bool,
    ) -> SapBridgeResult<HanaMemorySource> {
        let tables = self.list_tables_async().await?;
        let mut mem = HanaMemorySource::new(HanaSourceKind::PostgresMirror, self.label.clone());
        for t in tables {
            let canonical = normalize_sap_table_name(&t);
            if !allow_gdpr_sensitive_tables && crate::hana::pii::is_gdpr_denied_table(&canonical) {
                let cols = self.describe_table_async(&t).await?;
                mem.insert_table(canonical, cols, Vec::new());
                continue;
            }
            if let Some(deny) = table_denylist
                && deny.contains(&canonical)
            {
                let cols = self.describe_table_async(&t).await?;
                mem.insert_table(canonical, cols, Vec::new());
                continue;
            }
            if let Some(allow) = table_allowlist
                && !allow.is_empty()
                && !allow.contains(&canonical)
            {
                continue;
            }
            let cols = self.describe_table_async(&t).await?;
            if let Some(m) = mandt_filter.map(str::trim).filter(|s| !s.is_empty()) {
                let excluded = self.excluded_client_counts_async(&t, m).await?;
                mem.set_excluded_client_counts(&canonical, excluded);
            }
            let fy_for_table = if is_transactional_fy_table(&canonical) {
                fiscal_year_from
            } else {
                None
            };
            let rows = self
                .query_rows_paginated_async(&t, mandt_filter, fy_for_table, DEFAULT_HANA_CHUNK_SIZE)
                .await?;
            mem.insert_table(canonical, cols, rows);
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
/// Returns `true` for high-volume transactional SAP tables eligible for `fiscal_year_from` pushdown.
pub fn is_transactional_fy_table(canonical_table: &str) -> bool {
    matches!(
        canonical_table,
        "ACDOCA"
            | "BKPF"
            | "MATDOC"
            | "EKBE"
            | "RBKP"
            | "RSEG"
            | "CDHDR"
            | "CDPOS"
            | "FEBKO"
            | "FEBEP"
            | "FEBRE"
            | "REGUH"
            | "REGUP"
            | "FQM_FLOW"
            | "CKMLCR"
    )
}

#[derive(Debug, Clone)]
pub struct HanaHttpSqlSource {
    base_url: String,
    schema: String,
    bearer_token: Option<String>,
    basic_auth: Option<(String, String)>,
    timeout: Duration,
    page_size: usize,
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
        let timeout = Duration::from_secs(60);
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
            page_size: DEFAULT_HANA_CHUNK_SIZE,
            client,
        })
    }

    pub fn with_schema(mut self, schema: impl Into<String>) -> SapBridgeResult<Self> {
        let (sc_opt, bare) = split_schema_and_table(&schema.into())?;
        if sc_opt.is_some() {
            return Err(SapBridgeError::Validation(
                "HANA schema name must be a single identifier without dots".into(),
            ));
        }
        self.schema = bare;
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

    pub fn with_timeout(mut self, timeout: Duration) -> SapBridgeResult<Self> {
        let clamped = timeout.max(Duration::from_secs(1));
        self.client = reqwest::Client::builder()
            .timeout(clamped)
            .build()
            .map_err(|e| {
                SapBridgeError::Validation(format!(
                    "failed to rebuild HANA HTTP client with timeout {}s: {e}",
                    clamped.as_secs()
                ))
            })?;
        self.timeout = clamped;
        Ok(self)
    }

    pub fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = page_size.max(1);
        self
    }

    fn resolve_schema_and_table(&self, table: &str) -> SapBridgeResult<(String, String)> {
        let (schema_opt, tbl) = split_schema_and_table(table)?;
        Ok((
            schema_opt.unwrap_or_else(|| self.schema.clone()).to_ascii_uppercase(),
            tbl.to_ascii_uppercase(),
        ))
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

    /// Executes a validated read-only SQL query against `POST {base_url}/sql` via `reqwest`
    /// (supports `https://` via `rustls-tls`, Basic Auth, Bearer Auth, and configurable timeout).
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
        let resp = req.send().await.map_err(|e| {
            SapBridgeError::Validation(format!(
                "HANA HTTP SQL request to '{}' failed (timeout={}s): {e}",
                self.sql_endpoint(),
                self.timeout.as_secs()
            ))
        })?;
        let status = resp.status();
        let body = resp.text().await.map_err(|e| {
            SapBridgeError::Validation(format!(
                "HANA HTTP SQL response body read failed from '{}': {e}",
                self.sql_endpoint()
            ))
        })?;
        if !status.is_success() {
            let auth_hint = if status.as_u16() == 401 || status.as_u16() == 403 {
                " (check Bearer token or Basic Auth credentials and read-only HANA grant)"
            } else {
                ""
            };
            let body_preview: String = body.chars().take(400).collect();
            return Err(SapBridgeError::Validation(format!(
                "HANA HTTP SQL '{}' returned HTTP {status}{auth_hint}: {body_preview}",
                self.sql_endpoint()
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
                .map(|s| normalize_sap_table_name(s))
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
        let (schema, safe) = self.resolve_schema_and_table(table)?;
        let sql = format!(
            "SELECT COLUMN_NAME, DATA_TYPE_NAME, IS_NULLABLE FROM SYS.TABLE_COLUMNS \
             WHERE SCHEMA_NAME = '{}' AND TABLE_NAME = '{}' ORDER BY POSITION",
            schema.replace('\'', "''"),
            safe.replace('\'', "''")
        );
        let rows = self.execute_read_only_sql_async(&sql).await?;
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

    pub async fn excluded_client_counts_async(
        &self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        if target.is_empty() {
            return Ok(BTreeMap::new());
        }
        let (schema, safe) = self.resolve_schema_and_table(table)?;
        let cols = self.describe_table_async(table).await.unwrap_or_default();
        let Some(client_col) = find_client_column(&cols) else {
            return Ok(BTreeMap::new());
        };
        let sql = format!(
            "SELECT {} AS CLIENT_VAL, COUNT(*) AS ROW_CNT FROM {}.{} WHERE {} <> '{}' GROUP BY {}",
            quote_single_ident(client_col)?,
            quote_single_ident(&schema)?,
            quote_single_ident(&safe)?,
            quote_single_ident(client_col)?,
            target.replace('\'', "''"),
            quote_single_ident(client_col)?
        );
        let rows = self.execute_read_only_sql_async(&sql).await?;
        Ok(parse_excluded_client_rows(&rows, client_col, target))
    }

    pub async fn query_rows_async(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<Vec<HanaRow>> {
        self.query_rows_paginated_async(table, mandt_filter, None, self.page_size)
            .await
    }

    pub async fn query_rows_paginated_async(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        page_size: usize,
    ) -> SapBridgeResult<Vec<HanaRow>> {
        let (schema, safe) = self.resolve_schema_and_table(table)?;
        let cols = self.describe_table_async(table).await.unwrap_or_default();
        let client_col = find_client_column(&cols).map(ToOwned::to_owned);
        let fy_col = find_fiscal_year_column(&cols).map(ToOwned::to_owned);
        let where_clause = build_http_where_clause(
            client_col.as_deref(),
            mandt_filter,
            fy_col.as_deref(),
            fiscal_year_from,
        )?;
        let limit = page_size.max(1);
        let mut offset = 0usize;
        let mut all_rows = Vec::new();
        let mut prev_page: Option<Vec<HanaRow>> = None;

        loop {
            let sql = format!(
                "SELECT * FROM {}.{}{where_clause} LIMIT {limit} OFFSET {offset}",
                quote_single_ident(&schema)?,
                quote_single_ident(&safe)?
            );
            let page = self.execute_read_only_sql_async(&sql).await?;
            let raw_len = page.len();
            if offset > 0 && prev_page.as_ref() == Some(&page) {
                // Guard against gateways/mocks ignoring OFFSET.
                break;
            }
            let filtered = filter_rows_by_mandt(page.clone(), client_col.as_deref(), mandt_filter);
            for r in filtered {
                if fiscal_year_from.is_none()
                    || fy_col.is_some()
                    || row_matches_fiscal_year_from(&r, None, fiscal_year_from)
                {
                    all_rows.push(r);
                }
            }
            if raw_len < limit {
                break;
            }
            prev_page = Some(page);
            offset += limit;
        }
        Ok(all_rows)
    }

    /// Snapshots all discovered tables over HTTPS/HTTP via `reqwest` into a [`HanaMemorySource`]
    /// tagged [`HanaSourceKind::HttpSql`].
    pub async fn snapshot_to_memory_source(
        &self,
        mandt_filter: Option<&str>,
    ) -> SapBridgeResult<HanaMemorySource> {
        self.snapshot_to_memory_source_with_options(mandt_filter, None, None, None, false)
            .await
    }

    pub async fn snapshot_to_memory_source_with_options(
        &self,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        table_allowlist: Option<&BTreeSet<String>>,
        table_denylist: Option<&BTreeSet<String>>,
        allow_gdpr_sensitive_tables: bool,
    ) -> SapBridgeResult<HanaMemorySource> {
        let tables = self.list_tables_async().await?;
        let mut mem = HanaMemorySource::new(
            HanaSourceKind::HttpSql,
            format!("{} ({})", self.base_url, self.schema),
        );
        for t in tables {
            let canonical = normalize_sap_table_name(&t);
            if !allow_gdpr_sensitive_tables && crate::hana::pii::is_gdpr_denied_table(&canonical) {
                let cols = self.describe_table_async(&t).await.unwrap_or_default();
                mem.insert_table(canonical, cols, Vec::new());
                continue;
            }
            if let Some(deny) = table_denylist
                && deny.contains(&canonical)
            {
                let cols = self.describe_table_async(&t).await.unwrap_or_default();
                mem.insert_table(canonical, cols, Vec::new());
                continue;
            }
            if let Some(allow) = table_allowlist
                && !allow.is_empty()
                && !allow.contains(&canonical)
            {
                continue;
            }
            let mut cols = self.describe_table_async(&t).await?;
            if let Some(m) = mandt_filter.map(str::trim).filter(|s| !s.is_empty())
                && let Ok(excluded) = self.excluded_client_counts_async(&t, m).await
            {
                mem.set_excluded_client_counts(&canonical, excluded);
            }
            let fy_for_table = if is_transactional_fy_table(&canonical) {
                fiscal_year_from
            } else {
                None
            };
            let rows = self
                .query_rows_paginated_async(&t, mandt_filter, fy_for_table, self.page_size)
                .await?;
            if cols.is_empty()
                && let Some(first) = rows.first()
            {
                cols = first
                    .keys()
                    .map(|k| HanaColumnMeta::new(k, "NVARCHAR", true))
                    .collect();
            }
            mem.insert_table(canonical, cols, rows);
        }
        Ok(mem)
    }

    fn execute_sync_http(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        let Some(rest) = self.base_url.strip_prefix("http://") else {
            return Err(SapBridgeError::Validation(format!(
                "synchronous HanaSqlSource on HTTPS endpoint '{}' requires async \
                 HanaHttpSqlSource::snapshot_to_memory_source().await or \
                 execute_read_only_sql_async().await (powered by reqwest rustls-tls)",
                self.base_url
            )));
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
            SapBridgeError::Validation(format!(
                "HANA HTTP SQL connect to '{addr}' failed (timeout={}s): {e}",
                self.timeout.as_secs()
            ))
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
        } else if let Some((ref user, ref pass)) = self.basic_auth {
            let b64 = encode_base64_basic(format!("{user}:{pass}").as_bytes());
            req_text.push_str(&format!("Authorization: Basic {b64}\r\n"));
        }
        req_text.push_str("\r\n");
        req_text.push_str(&payload);

        stream.write_all(req_text.as_bytes())?;
        stream.flush()?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw)?;
        let raw_str = String::from_utf8_lossy(&raw);
        let (head, body_raw) = raw_str.split_once("\r\n\r\n").ok_or_else(|| {
            SapBridgeError::Validation(format!(
                "malformed HTTP response from HANA HTTP SQL endpoint '{}'",
                self.sql_endpoint()
            ))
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
            let auth_hint = if status_code == 401 || status_code == 403 {
                " (check Bearer token or Basic Auth credentials)"
            } else {
                ""
            };
            let body_preview: String = body.chars().take(400).collect();
            return Err(SapBridgeError::Validation(format!(
                "HANA HTTP SQL '{}' returned HTTP {status_code}{auth_hint}: {body_preview}",
                self.sql_endpoint()
            )));
        }
        parse_http_sql_rows(&body)
    }
}

fn build_http_where_clause(
    client_col: Option<&str>,
    mandt_filter: Option<&str>,
    fy_col: Option<&str>,
    fiscal_year_from: Option<i32>,
) -> SapBridgeResult<String> {
    let mut parts = Vec::new();
    if let (Some(c), Some(m)) = (
        client_col,
        mandt_filter.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        parts.push(format!(
            "{} = '{}'",
            quote_single_ident(c)?,
            m.replace('\'', "''")
        ));
    }
    if let (Some(fc), Some(min_fy)) = (fy_col, fiscal_year_from) {
        parts.push(format!("{} >= '{min_fy}'", quote_single_ident(fc)?));
    }
    if parts.is_empty() {
        Ok(String::new())
    } else {
        Ok(format!(" WHERE {}", parts.join(" AND ")))
    }
}

fn parse_excluded_client_rows(
    rows: &[HanaRow],
    client_col: &str,
    target_mandt: &str,
) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for r in rows {
        if let Some(cnt_str) = r.get("ROW_CNT").or_else(|| r.get("COUNT(*)")).or_else(|| r.get("CNT")) {
            let client = r
                .get("CLIENT_VAL")
                .or_else(|| r.get(client_col))
                .map(|s| s.trim())
                .unwrap_or("");
            if client != target_mandt
                && let Ok(cnt) = cnt_str.trim().parse::<usize>()
                && cnt > 0
            {
                *out.entry(client.to_string()).or_insert(0) += cnt;
            }
        } else if let Some(raw_client) = r.get(client_col) {
            // Fallback for mock servers returning raw rows instead of GROUP BY aggregates.
            let trimmed = raw_client.trim();
            if trimmed != target_mandt {
                *out.entry(trimmed.to_string()).or_insert(0) += 1;
            }
        }
    }
    out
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
                .map(|s| normalize_sap_table_name(s))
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
        let (schema, safe) = self.resolve_schema_and_table(table)?;
        let sql = format!(
            "SELECT COLUMN_NAME, DATA_TYPE_NAME, IS_NULLABLE FROM SYS.TABLE_COLUMNS \
             WHERE SCHEMA_NAME = '{}' AND TABLE_NAME = '{}' ORDER BY POSITION",
            schema.replace('\'', "''"),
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
        let mut out = Vec::new();
        self.query_rows_chunked(table, mandt_filter, self.page_size, &mut |batch| {
            out.extend(batch);
            Ok(())
        })?;
        Ok(out)
    }

    fn excluded_client_counts(
        &self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        if target.is_empty() {
            return Ok(BTreeMap::new());
        }
        let (schema, safe) = self.resolve_schema_and_table(table)?;
        let cols = self.describe_table(table).unwrap_or_default();
        let Some(client_col) = find_client_column(&cols) else {
            return Ok(BTreeMap::new());
        };
        let sql = format!(
            "SELECT {} AS CLIENT_VAL, COUNT(*) AS ROW_CNT FROM {}.{} WHERE {} <> '{}' GROUP BY {}",
            quote_single_ident(client_col)?,
            quote_single_ident(&schema)?,
            quote_single_ident(&safe)?,
            quote_single_ident(client_col)?,
            target.replace('\'', "''"),
            quote_single_ident(client_col)?
        );
        let rows = self.execute_sync_http(&sql)?;
        Ok(parse_excluded_client_rows(&rows, client_col, target))
    }

    fn query_rows_chunked(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        self.query_rows_chunked_filtered(table, mandt_filter, None, chunk_size, visitor)
    }

    fn query_rows_chunked_filtered(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        let (schema, safe) = self.resolve_schema_and_table(table)?;
        let cols = self.describe_table(table).unwrap_or_default();
        let client_col = find_client_column(&cols).map(ToOwned::to_owned);
        let fy_col = find_fiscal_year_column(&cols).map(ToOwned::to_owned);
        let where_clause = build_http_where_clause(
            client_col.as_deref(),
            mandt_filter,
            fy_col.as_deref(),
            fiscal_year_from,
        )?;
        let limit = chunk_size.max(1);
        let mut offset = 0usize;
        let mut total = 0usize;
        let mut prev_page: Option<Vec<HanaRow>> = None;

        loop {
            let sql = format!(
                "SELECT * FROM {}.{}{where_clause} LIMIT {limit} OFFSET {offset}",
                quote_single_ident(&schema)?,
                quote_single_ident(&safe)?
            );
            let page = self.execute_sync_http(&sql)?;
            let raw_len = page.len();
            if offset > 0 && prev_page.as_ref() == Some(&page) {
                break;
            }
            let filtered: Vec<HanaRow> =
                filter_rows_by_mandt(page.clone(), client_col.as_deref(), mandt_filter)
                    .into_iter()
                    .filter(|r| {
                        fiscal_year_from.is_none()
                            || fy_col.is_some()
                            || row_matches_fiscal_year_from(r, None, fiscal_year_from)
                    })
                    .collect();
            if !filtered.is_empty() {
                total += filtered.len();
                visitor(filtered)?;
            }
            if raw_len < limit {
                break;
            }
            prev_page = Some(page);
            offset += limit;
        }
        Ok(total)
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

/// Metadata describing one discovered table data file inside a HANA CSV export directory.
#[derive(Debug, Clone)]
struct CsvTableFileEntry {
    data_path: PathBuf,
    has_header_row: bool,
    /// Optional ordered `(COLUMN_NAME, DATA_TYPE)` extracted from native HANA `create.sql`
    /// or sibling header metadata (`header.csv` / `columns.txt`).
    external_columns: Option<Vec<(String, String)>>,
}

/// Parses ordered `(COLUMN_NAME, DATA_TYPE)` definitions from a native SAP HANA `EXPORT ... AS CSV`
/// `create.sql` DDL file (e.g. `CREATE COLUMN TABLE "SAPHANADB"."ACDOCA" ("RCLNT" NVARCHAR(3), ...)`).
fn parse_hana_create_sql_columns(sql: &str) -> Vec<(String, String)> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let Some(open_paren) = sql.find('(') else {
        return Vec::new();
    };
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut close_paren = None;
    let mut i = open_paren;
    while i < len {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                if i + 1 < len && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'"' {
                if i + 1 < len && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    close_paren = Some(i);
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let Some(end_idx) = close_paren else {
        return Vec::new();
    };
    let body = &sql[open_paren + 1..end_idx];

    // Split top-level comma-separated column/constraint clauses.
    let mut clauses = Vec::new();
    let mut start = 0usize;
    let mut cdepth = 0i32;
    let mut c_single = false;
    let mut c_double = false;
    let b_bytes = body.as_bytes();
    let mut j = 0usize;
    while j < b_bytes.len() {
        let ch = b_bytes[j];
        if c_single {
            if ch == b'\'' {
                c_single = false;
            }
        } else if c_double {
            if ch == b'"' {
                c_double = false;
            }
        } else {
            match ch {
                b'\'' => c_single = true,
                b'"' => c_double = true,
                b'(' => cdepth += 1,
                b')' => cdepth -= 1,
                b',' if cdepth == 0 => {
                    clauses.push(body[start..j].trim());
                    start = j + 1;
                }
                _ => {}
            }
        }
        j += 1;
    }
    if start < body.len() {
        clauses.push(body[start..].trim());
    }

    let mut cols = Vec::new();
    for clause in clauses {
        let trimmed = clause.trim();
        if trimmed.is_empty() {
            continue;
        }
        let upper_start = trimmed.to_ascii_uppercase();
        if upper_start.starts_with("PRIMARY KEY")
            || upper_start.starts_with("UNIQUE")
            || upper_start.starts_with("CONSTRAINT")
            || upper_start.starts_with("FOREIGN KEY")
            || upper_start.starts_with("CHECK")
            || upper_start.starts_with("INDEX")
            || upper_start.starts_with("FULLTEXT")
        {
            continue;
        }
        // Extract first token (quoted or bare column name) and second token (SQL data type).
        let (col_name, rest) = if let Some(after_q) = trimmed.strip_prefix('"') {
            if let Some(end_q) = after_q.find('"') {
                (&after_q[..end_q], after_q[end_q + 1..].trim())
            } else {
                continue;
            }
        } else {
            let mut split = trimmed.splitn(2, char::is_whitespace);
            let first = split.next().unwrap_or("");
            let rem = split.next().unwrap_or("").trim();
            (first.trim_matches('`'), rem)
        };
        let col_upper = col_name.trim().to_ascii_uppercase();
        if col_upper.is_empty() {
            continue;
        }
        let dtype_raw = rest
            .split_whitespace()
            .next()
            .unwrap_or("NVARCHAR")
            .split('(')
            .next()
            .unwrap_or("NVARCHAR")
            .trim()
            .to_ascii_uppercase();
        let dtype = if dtype_raw.is_empty() {
            "NVARCHAR".to_string()
        } else {
            dtype_raw
        };
        cols.push((col_upper, dtype));
    }
    cols
}

/// Read-only adapter for SAP HANA `EXPORT "SAPHANADB"."*" AS CSV` export directories.
///
/// Supports:
/// - flat `<TABLE>.csv` and `<SCHEMA>.<TABLE>.csv` files (header row)
/// - `<TABLE>/data.csv` directories (header row)
/// - native SAP HANA `index/<SCHEMA>/<TABLE>/data` (extensionless, headerless) paired with
///   `create.sql` (or `header.csv` / `columns.txt`)
/// - optional `DD03L.csv` dictionary data-type enrichment
#[derive(Debug, Clone)]
pub struct HanaCsvExportDirSource {
    root_dir: PathBuf,
    table_files: BTreeMap<String, CsvTableFileEntry>,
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

        let mut table_files: BTreeMap<String, CsvTableFileEntry> = BTreeMap::new();
        Self::scan_dir(&root, &mut table_files)?;

        // Optional DD03L SAP dictionary data-type enrichment.
        let mut dd03l_types: BTreeMap<(String, String), String> = BTreeMap::new();
        if let Some(dd_entry) = table_files.get("DD03L").cloned() {
            let _ = Self::stream_csv_entry(&dd_entry, None, None, DEFAULT_HANA_CHUNK_SIZE, &mut |batch| {
                for row in batch {
                    let tab = row
                        .get("TABNAME")
                        .map(|s| normalize_sap_table_name(s))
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
                Ok(())
            })?;
        }

        Ok(Self {
            root_dir: root,
            table_files,
            dd03l_types,
        })
    }

    fn read_external_dir_columns(dir: &Path) -> Option<Vec<(String, String)>> {
        let create_sql = dir.join("create.sql");
        if create_sql.is_file()
            && let Ok(text) = fs::read_to_string(&create_sql)
        {
            let parsed = parse_hana_create_sql_columns(&text);
            if !parsed.is_empty() {
                return Some(parsed);
            }
        }
        for meta_name in ["header.csv", "columns.txt", "schema.csv"] {
            let meta_path = dir.join(meta_name);
            if meta_path.is_file()
                && let Ok(hdrs) = Self::read_csv_header_only(&meta_path)
                && !hdrs.is_empty()
            {
                return Some(
                    hdrs.into_iter()
                        .map(|h| (h, "NVARCHAR".to_string()))
                        .collect(),
                );
            }
        }
        None
    }

    fn scan_dir(dir: &Path, out: &mut BTreeMap<String, CsvTableFileEntry>) -> SapBridgeResult<()> {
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
                    if stem.eq_ignore_ascii_case("header") || stem.eq_ignore_ascii_case("schema") {
                        continue;
                    }
                    if stem.eq_ignore_ascii_case("data") {
                        if let Some(parent_name) = path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                        {
                            let key = normalize_sap_table_name(parent_name);
                            let ext_cols = path.parent().and_then(Self::read_external_dir_columns);
                            out.insert(
                                key,
                                CsvTableFileEntry {
                                    data_path: path,
                                    has_header_row: true,
                                    external_columns: ext_cols,
                                },
                            );
                        }
                    } else {
                        let key = normalize_sap_table_name(stem);
                        if !key.is_empty() {
                            out.insert(
                                key,
                                CsvTableFileEntry {
                                    data_path: path,
                                    has_header_row: true,
                                    external_columns: None,
                                },
                            );
                        }
                    }
                }
            } else if path.is_dir() {
                let data_csv = path.join("data.csv");
                let native_data = path.join("data");
                if data_csv.is_file() {
                    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                        let key = normalize_sap_table_name(name);
                        let ext_cols = Self::read_external_dir_columns(&path);
                        out.insert(
                            key,
                            CsvTableFileEntry {
                                data_path: data_csv,
                                has_header_row: true,
                                external_columns: ext_cols,
                            },
                        );
                    }
                } else if native_data.is_file() {
                    // Native SAP HANA `EXPORT ... AS CSV` writes extensionless `index/<SCHEMA>/<TABLE>/data`
                    // plus `create.sql` (or optional header metadata).
                    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                        let key = normalize_sap_table_name(name);
                        let ext_cols = Self::read_external_dir_columns(&path);
                        let has_header = ext_cols.is_none();
                        out.insert(
                            key,
                            CsvTableFileEntry {
                                data_path: native_data,
                                has_header_row: has_header,
                                external_columns: ext_cols,
                            },
                        );
                    }
                } else {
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

    fn detect_delimiter(path: &Path) -> SapBridgeResult<u8> {
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut first_line = String::new();
        let _ = reader.read_line(&mut first_line)?;
        if first_line.contains(';') && !first_line.contains(',') {
            Ok(b';')
        } else {
            Ok(b',')
        }
    }

    /// Reads ONLY the header line of a CSV file (avoiding a full-file read in `describe_table`).
    fn read_csv_header_only(path: &Path) -> SapBridgeResult<Vec<String>> {
        let delimiter = Self::detect_delimiter(path)?;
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
                    .trim_matches('"')
                    .to_ascii_uppercase()
            })
            .filter(|h| !h.is_empty())
            .collect();
        Ok(headers)
    }

    fn resolve_entry(&self, table: &str) -> SapBridgeResult<(String, &CsvTableFileEntry)> {
        let key = normalize_sap_table_name(table);
        let entry = self.table_files.get(&key).ok_or_else(|| {
            SapBridgeError::Validation(format!(
                "table '{key}' not found in HANA CSV export dir '{}'",
                self.root_dir.display()
            ))
        })?;
        Ok((key, entry))
    }

    fn stream_csv_entry(
        entry: &CsvTableFileEntry,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        let delimiter = Self::detect_delimiter(&entry.data_path)?;
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(entry.has_header_row)
            .flexible(true)
            .from_path(&entry.data_path)?;

        let headers: Vec<String> = if entry.has_header_row {
            rdr.headers()?
                .iter()
                .map(|h| {
                    h.trim_start_matches('\u{feff}')
                        .trim()
                        .trim_matches('"')
                        .to_ascii_uppercase()
                })
                .collect()
        } else if let Some(ref ext) = entry.external_columns {
            ext.iter().map(|(c, _)| c.clone()).collect()
        } else {
            Vec::new()
        };

        let client_idx = headers
            .iter()
            .position(|h| h == "MANDT")
            .or_else(|| headers.iter().position(|h| h == "RCLNT"));
        let fy_col = ["GJAHR", "MJAHR", "BDATJ"]
            .iter()
            .find(|cand| headers.iter().any(|h| h == *cand))
            .copied();
        let target_mandt = mandt_filter.map(str::trim).filter(|s| !s.is_empty());

        let batch_cap = chunk_size.max(1);
        let mut batch = Vec::with_capacity(batch_cap.min(4096));
        let mut yielded = 0usize;

        for rec_res in rdr.records() {
            let rec = rec_res?;
            if let (Some(c_idx), Some(target)) = (client_idx, target_mandt) {
                let val = rec.get(c_idx).unwrap_or("").trim();
                if val != target {
                    continue;
                }
            }
            let mut map = BTreeMap::new();
            for (idx, h) in headers.iter().enumerate() {
                if h.is_empty() {
                    continue;
                }
                let val = rec
                    .get(idx)
                    .unwrap_or("")
                    .trim_start_matches('\u{feff}')
                    .trim()
                    .to_string();
                map.insert(h.clone(), val);
            }
            if map.is_empty() {
                continue;
            }
            if fiscal_year_from.is_some()
                && !row_matches_fiscal_year_from(&map, fy_col, fiscal_year_from)
            {
                continue;
            }
            batch.push(map);
            yielded += 1;
            if batch.len() >= batch_cap {
                let flush = std::mem::replace(&mut batch, Vec::with_capacity(batch_cap.min(4096)));
                visitor(flush)?;
            }
        }
        if !batch.is_empty() {
            visitor(batch)?;
        }
        Ok(yielded)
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
        let (key, entry) = self.resolve_entry(table)?;
        if let Some(ref ext) = entry.external_columns {
            return Ok(ext
                .iter()
                .map(|(h, sql_type)| {
                    let dtype = self
                        .dd03l_types
                        .get(&(key.clone(), h.clone()))
                        .cloned()
                        .unwrap_or_else(|| sql_type.clone());
                    HanaColumnMeta::new(h.clone(), dtype, true)
                })
                .collect());
        }
        let headers = Self::read_csv_header_only(&entry.data_path)?;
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
        let mut out = Vec::new();
        self.query_rows_chunked(table, mandt_filter, DEFAULT_HANA_CHUNK_SIZE, &mut |batch| {
            out.extend(batch);
            Ok(())
        })?;
        Ok(out)
    }

    fn count_all_rows(&self, table: &str) -> SapBridgeResult<usize> {
        let (_, entry) = self.resolve_entry(table)?;
        let delimiter = Self::detect_delimiter(&entry.data_path)?;
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(entry.has_header_row)
            .flexible(true)
            .from_path(&entry.data_path)?;
        let mut cnt = 0usize;
        for rec in rdr.records() {
            let _ = rec?;
            cnt += 1;
        }
        Ok(cnt)
    }

    fn excluded_client_counts(
        &self,
        table: &str,
        target_mandt: &str,
    ) -> SapBridgeResult<BTreeMap<String, usize>> {
        let target = target_mandt.trim();
        if target.is_empty() {
            return Ok(BTreeMap::new());
        }
        let (_, entry) = self.resolve_entry(table)?;
        let cols = self.describe_table(table)?;
        let Some(client_idx) = cols
            .iter()
            .position(|c| c.name == "MANDT")
            .or_else(|| cols.iter().position(|c| c.name == "RCLNT"))
        else {
            return Ok(BTreeMap::new());
        };
        let delimiter = Self::detect_delimiter(&entry.data_path)?;
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(entry.has_header_row)
            .flexible(true)
            .from_path(&entry.data_path)?;
        let mut counts = BTreeMap::new();
        for rec_res in rdr.records() {
            let rec = rec_res?;
            let val = rec
                .get(client_idx)
                .unwrap_or("")
                .trim_start_matches('\u{feff}')
                .trim();
            if val != target {
                *counts.entry(val.to_string()).or_insert(0) += 1;
            }
        }
        Ok(counts)
    }

    fn query_rows_chunked(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        let (_, entry) = self.resolve_entry(table)?;
        Self::stream_csv_entry(entry, mandt_filter, None, chunk_size, visitor)
    }

    fn query_rows_chunked_filtered(
        &self,
        table: &str,
        mandt_filter: Option<&str>,
        fiscal_year_from: Option<i32>,
        chunk_size: usize,
        visitor: &mut dyn FnMut(Vec<HanaRow>) -> SapBridgeResult<()>,
    ) -> SapBridgeResult<usize> {
        let (_, entry) = self.resolve_entry(table)?;
        Self::stream_csv_entry(entry, mandt_filter, fiscal_year_from, chunk_size, visitor)
    }

    fn execute_read_only_sql(&self, sql: &str) -> SapBridgeResult<Vec<HanaRow>> {
        validate_read_only_sql(sql)?;
        execute_simple_select_over_source(self, sql)
    }
}
