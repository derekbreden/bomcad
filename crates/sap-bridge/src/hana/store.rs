//! Lossless SQLite persistence store (`HanaSandboxStore`) inside `TenantDb` for HANA runs,
//! 100% column lineage & `ZZ_*` extensions, custom `Z*` tables, hydrated domain projections,
//! baseline snapshots, local sandbox deltas, `compare_vs_source`, and `reset_to_snapshot`.
//!
//! Keeps `bomcad_platform_db::LATEST_SCHEMA_VERSION == 1` untouched by using idempotent
//! `CREATE TABLE IF NOT EXISTS hana_*` DDL (the exact pattern used by `MasterStore::init_schema`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use bomcad_erp_core::{Currency, ErpError, JournalEntry};
use bomcad_master::{ListQuery, MasterStore, PurchaseOrderRecord, SalesOrderRecord};
use bomcad_platform_db::TenantDb;

use crate::error::{SapBridgeError, SapBridgeResult};
use crate::hana::basis::{
    SapOrgTopology, TcurxTable, normalize_price_per_unit, parse_sap_decimal,
};
use crate::hana::schema::{
    BaselineChecksums, ColumnLineageRecord, CoverageScorecard, CustomTablePage,
    CustomTableRowRecord, DualWriteCounts, ExtensionSearchHit, HanaImportReport, HanaRunMetadata,
    ResetSnapshotReport, SandboxDelta, SourceCompareReport, SourceParityCheck, domain_keys,
};
use crate::hana::source::{
    DEFAULT_HANA_CHUNK_SIZE, HanaRow, HanaSourceKind, HanaSqlSource, normalize_sap_table_name,
};

/// Maximum number of custom-table rows returned inline in coverage previews (`T3` safeguard:
/// keeps `ZBK_ECO_REDLINE`'s 14 rows 100% inline while bounding huge tables).
pub const DEFAULT_CUSTOM_TABLE_INLINE_CAP: usize = 100;

const HANA_SANDBOX_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS hana_sandbox_runs (
    run_id            TEXT PRIMARY KEY,
    sandbox_id        TEXT NOT NULL,
    source_kind       TEXT NOT NULL,
    source_label      TEXT NOT NULL,
    mandt             TEXT NOT NULL,
    as_of_date        TEXT NOT NULL,
    pii_masked        INTEGER NOT NULL,
    imported_at       TEXT NOT NULL,
    scorecard_json    TEXT NOT NULL,
    dual_write_json   TEXT NOT NULL,
    checksums_json    TEXT NOT NULL,
    baseline_max_seq  INTEGER NOT NULL DEFAULT 0,
    source_locator    TEXT,
    source_schema     TEXT
);

CREATE INDEX IF NOT EXISTS idx_hana_runs_imported_at
    ON hana_sandbox_runs (imported_at DESC);

CREATE TABLE IF NOT EXISTS hana_lineage_extensions (
    run_id            TEXT NOT NULL,
    entity_kind       TEXT NOT NULL,
    entity_id         TEXT NOT NULL,
    sap_table         TEXT NOT NULL,
    sap_key           TEXT NOT NULL,
    mandt             TEXT NOT NULL,
    pii_masked        INTEGER NOT NULL,
    scaling_note      TEXT,
    raw_columns_json  TEXT NOT NULL,
    zz_extensions_json TEXT NOT NULL,
    search_blob       TEXT NOT NULL,
    PRIMARY KEY (run_id, entity_kind, entity_id, sap_table, sap_key)
);

CREATE INDEX IF NOT EXISTS idx_hana_lineage_entity
    ON hana_lineage_extensions (run_id, entity_kind, entity_id);

CREATE INDEX IF NOT EXISTS idx_hana_lineage_table
    ON hana_lineage_extensions (run_id, sap_table);

CREATE TABLE IF NOT EXISTS hana_custom_tables (
    run_id            TEXT NOT NULL,
    sap_table         TEXT NOT NULL,
    row_index         INTEGER NOT NULL,
    sap_key           TEXT NOT NULL,
    mandt             TEXT NOT NULL,
    pii_masked        INTEGER NOT NULL,
    columns_json      TEXT NOT NULL,
    search_blob       TEXT NOT NULL,
    PRIMARY KEY (run_id, sap_table, row_index)
);

CREATE INDEX IF NOT EXISTS idx_hana_custom_table
    ON hana_custom_tables (run_id, sap_table);

CREATE TABLE IF NOT EXISTS hana_domain_projections (
    run_id            TEXT NOT NULL,
    domain_key        TEXT NOT NULL,
    is_baseline       INTEGER NOT NULL DEFAULT 0,
    payload_json      TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    PRIMARY KEY (run_id, domain_key, is_baseline)
);

CREATE TABLE IF NOT EXISTS hana_sandbox_deltas (
    delta_id          TEXT PRIMARY KEY,
    run_id            TEXT NOT NULL,
    entity_kind       TEXT NOT NULL,
    entity_id         TEXT NOT NULL,
    action            TEXT NOT NULL,
    summary           TEXT NOT NULL,
    before_json       TEXT NOT NULL,
    after_json        TEXT NOT NULL,
    actor_id          TEXT NOT NULL,
    created_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_hana_deltas_run
    ON hana_sandbox_deltas (run_id, created_at ASC);
"#;

fn format_utc(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_utc(raw: &str) -> SapBridgeResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| SapBridgeError::Validation(format!("invalid RFC3339 timestamp '{raw}': {e}")))
}

fn build_search_blob(
    sap_table: &str,
    entity_id: &str,
    sap_key: &str,
    zz: &BTreeMap<String, String>,
    raw: &BTreeMap<String, String>,
) -> String {
    let mut parts = vec![
        sap_table.to_ascii_lowercase(),
        entity_id.to_ascii_lowercase(),
        sap_key.to_ascii_lowercase(),
    ];
    for (k, v) in zz {
        if !v.trim().is_empty() {
            parts.push(format!("{}={}", k.to_ascii_lowercase(), v.to_ascii_lowercase()));
        }
    }
    for (k, v) in raw {
        if !v.trim().is_empty() {
            parts.push(format!("{}={}", k.to_ascii_lowercase(), v.to_ascii_lowercase()));
        }
    }
    parts.join(" ")
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

fn ensure_hana_column(
    conn: &Connection,
    table: &str,
    column: &str,
    col_ddl: &str,
) -> SapBridgeResult<()> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
    let cols = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
    for c in cols {
        let name = c.map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(());
        }
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {col_ddl};"))
        .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
    Ok(())
}

/// Stateless transactional persistence store for SAP HANA sandbox metadata, 100% column lineage,
/// custom `Z*` tables, hydrated domain projections, baseline snapshots, and local deltas.
pub struct HanaSandboxStore;

impl HanaSandboxStore {
    /// Creates all `hana_*` tables and indexes idempotently without modifying `PRAGMA user_version`.
    pub fn init_schema(conn: &Connection) -> SapBridgeResult<()> {
        conn.execute_batch(HANA_SANDBOX_DDL)
            .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        ensure_hana_column(conn, "hana_sandbox_runs", "baseline_max_seq", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_hana_column(conn, "hana_sandbox_runs", "source_locator", "TEXT")?;
        ensure_hana_column(conn, "hana_sandbox_runs", "source_schema", "TEXT")?;
        Ok(())
    }

    /// Initializes the `hana_*` tables on a [`TenantDb`].
    pub fn init_schema_on_db(db: &TenantDb) -> SapBridgeResult<()> {
        db.with_writer_tx(|tx| {
            Self::init_schema(tx).map_err(|e| ErpError::Storage(e.to_string()))?;
            Ok(())
        })?;
        Ok(())
    }

    /// Persists a completed ingestion run header (`hana_sandbox_runs`).
    pub fn save_run(conn: &Connection, report: &HanaImportReport) -> SapBridgeResult<()> {
        Self::save_run_with_baseline(conn, report, 0, None, None)
    }

    /// Persists a completed ingestion run header along with the `EventStore` `baseline_max_seq`
    /// checkpoint and sanitized source locator/schema for live `compare_vs_source_live` and full
    /// 3-store `reset_to_snapshot`.
    pub fn save_run_with_baseline(
        conn: &Connection,
        report: &HanaImportReport,
        baseline_max_seq: i64,
        source_locator: Option<&str>,
        source_schema: Option<&str>,
    ) -> SapBridgeResult<()> {
        let scorecard_json = serde_json::to_string(&report.scorecard)?;
        let dual_write_json = serde_json::to_string(&report.dual_write_counts)?;
        let checksums_json = serde_json::to_string(&report.checksums)?;
        conn.execute(
            "INSERT OR REPLACE INTO hana_sandbox_runs (
                run_id, sandbox_id, source_kind, source_label, mandt, as_of_date,
                pii_masked, imported_at, scorecard_json, dual_write_json, checksums_json,
                baseline_max_seq, source_locator, source_schema
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                report.run_id,
                report.sandbox_id,
                report.source_kind.as_str(),
                report.source_label,
                report.mandt,
                report.as_of_date.to_string(),
                if report.pii_masked { 1_i64 } else { 0_i64 },
                format_utc(report.imported_at),
                scorecard_json,
                dual_write_json,
                checksums_json,
                baseline_max_seq,
                source_locator,
                source_schema,
            ],
        )
        .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        Ok(())
    }

    /// Batch-inserts 100% column lineage & `ZZ_*` extension records for `run_id`.
    pub fn insert_lineage_records(
        conn: &Connection,
        run_id: &str,
        records: &[ColumnLineageRecord],
    ) -> SapBridgeResult<()> {
        let mut stmt = conn
            .prepare(
                "INSERT OR REPLACE INTO hana_lineage_extensions (
                    run_id, entity_kind, entity_id, sap_table, sap_key, mandt,
                    pii_masked, scaling_note, raw_columns_json, zz_extensions_json, search_blob
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )
            .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        for rec in records {
            let raw_json = serde_json::to_string(&rec.raw_columns)?;
            let zz_json = serde_json::to_string(&rec.zz_extensions)?;
            let blob = build_search_blob(
                &rec.sap_table,
                &rec.entity_id,
                &rec.sap_key,
                &rec.zz_extensions,
                &rec.raw_columns,
            );
            stmt.execute(params![
                run_id,
                rec.entity_kind,
                rec.entity_id,
                rec.sap_table,
                rec.sap_key,
                rec.mandt,
                if rec.pii_masked { 1_i64 } else { 0_i64 },
                rec.scaling_note.as_deref(),
                raw_json,
                zz_json,
                blob,
            ])
            .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        }
        Ok(())
    }

    /// Batch-inserts custom `Z*` and raw preserved table rows for `run_id`.
    pub fn insert_custom_table_rows(
        conn: &Connection,
        run_id: &str,
        rows: &[CustomTableRowRecord],
    ) -> SapBridgeResult<()> {
        let mut stmt = conn
            .prepare(
                "INSERT OR REPLACE INTO hana_custom_tables (
                    run_id, sap_table, row_index, sap_key, mandt, pii_masked,
                    columns_json, search_blob
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        let empty_zz = BTreeMap::new();
        for row in rows {
            let cols_json = serde_json::to_string(&row.columns)?;
            let blob = build_search_blob(&row.sap_table, &row.sap_key, &row.sap_key, &empty_zz, &row.columns);
            stmt.execute(params![
                run_id,
                row.sap_table,
                row.row_index as i64,
                row.sap_key,
                row.mandt,
                if row.pii_masked { 1_i64 } else { 0_i64 },
                cols_json,
                blob,
            ])
            .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        }
        Ok(())
    }

    /// Saves a hydrated domain projection as BOTH live (`is_baseline = 0`) and immutable baseline
    /// snapshot (`is_baseline = 1`) so `reset_to_snapshot` can cleanly undo sandbox mutations.
    pub fn save_domain_projection<T: Serialize>(
        conn: &Connection,
        run_id: &str,
        domain_key: &str,
        payload: &T,
        save_baseline: bool,
    ) -> SapBridgeResult<()> {
        let json_str = serde_json::to_string(payload)?;
        let now_str = format_utc(Utc::now());
        conn.execute(
            "INSERT OR REPLACE INTO hana_domain_projections (
                run_id, domain_key, is_baseline, payload_json, updated_at
             ) VALUES (?1, ?2, 0, ?3, ?4)",
            params![run_id, domain_key, &json_str, &now_str],
        )
        .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        if save_baseline {
            conn.execute(
                "INSERT OR REPLACE INTO hana_domain_projections (
                    run_id, domain_key, is_baseline, payload_json, updated_at
                 ) VALUES (?1, ?2, 1, ?3, ?4)",
                params![run_id, domain_key, &json_str, &now_str],
            )
            .map_err(|e| SapBridgeError::Erp(ErpError::Sqlite(e)))?;
        }
        Ok(())
    }

    /// Loads the latest ingested run report along with its `baseline_max_seq` checkpoint and
    /// sanitized source metadata.
    pub fn latest_run_meta(db: &TenantDb) -> SapBridgeResult<Option<HanaRunMetadata>> {
        db.with_reader(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='hana_sandbox_runs'",
                [],
                |r| r.get(0),
            )?;
            if exists == 0 {
                return Ok(None);
            }
            let has_baseline_col: bool = {
                let mut p = conn.prepare("PRAGMA table_info(hana_sandbox_runs)")?;
                let cols: Vec<String> = p
                    .query_map([], |r| r.get::<_, String>(1))?
                    .collect::<Result<Vec<_>, _>>()?;
                cols.iter().any(|c| c.eq_ignore_ascii_case("baseline_max_seq"))
            };

            let sql = if has_baseline_col {
                "SELECT run_id, sandbox_id, source_kind, source_label, mandt, as_of_date,
                        pii_masked, imported_at, scorecard_json, dual_write_json, checksums_json,
                        COALESCE(baseline_max_seq, 0), source_locator, source_schema
                 FROM hana_sandbox_runs
                 ORDER BY imported_at DESC LIMIT 1"
            } else {
                "SELECT run_id, sandbox_id, source_kind, source_label, mandt, as_of_date,
                        pii_masked, imported_at, scorecard_json, dual_write_json, checksums_json,
                        0, NULL, NULL
                 FROM hana_sandbox_runs
                 ORDER BY imported_at DESC LIMIT 1"
            };
            let row = conn
                .query_row(sql, [], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, i64>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                    ))
                })
                .optional()?;
            let Some((
                run_id,
                sandbox_id,
                source_kind_str,
                source_label,
                mandt,
                as_of_str,
                pii_masked_i,
                imported_at_str,
                scorecard_json,
                dual_write_json,
                checksums_json,
                baseline_max_seq,
                source_locator,
                source_schema,
            )) = row
            else {
                return Ok(None);
            };
            let source_kind = match source_kind_str.as_str() {
                "sqlite_mirror" => HanaSourceKind::SqliteMirror,
                "postgres_mirror" => HanaSourceKind::PostgresMirror,
                "http_sql" => HanaSourceKind::HttpSql,
                "csv_export_dir" => HanaSourceKind::CsvExportDir,
                _ => HanaSourceKind::MemorySnapshot,
            };
            let as_of_date = chrono::NaiveDate::parse_from_str(&as_of_str, "%Y-%m-%d")
                .map_err(|e| ErpError::Storage(format!("invalid as_of_date '{as_of_str}': {e}")))?;
            let imported_at = DateTime::parse_from_rfc3339(&imported_at_str)
                .map(|d| d.with_timezone(&Utc))
                .map_err(|e| ErpError::Storage(format!("invalid imported_at '{imported_at_str}': {e}")))?;
            let scorecard: CoverageScorecard = serde_json::from_str(&scorecard_json)?;
            let dual_write_counts: DualWriteCounts = serde_json::from_str(&dual_write_json)?;
            let checksums: BaselineChecksums = serde_json::from_str(&checksums_json)?;
            Ok(Some(HanaRunMetadata {
                report: HanaImportReport {
                    run_id,
                    sandbox_id,
                    source_kind,
                    source_label,
                    mandt,
                    as_of_date,
                    pii_masked: pii_masked_i != 0,
                    committed: true,
                    imported_at,
                    scorecard,
                    dual_write_counts,
                    checksums,
                },
                baseline_max_seq,
                source_locator,
                source_schema,
            }))
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Loads the latest ingested run report (`hana_sandbox_runs`).
    pub fn latest_run(db: &TenantDb) -> SapBridgeResult<Option<HanaImportReport>> {
        Ok(Self::latest_run_meta(db)?.map(|m| m.report))
    }

    /// Returns the persisted [`CoverageScorecard`] for the latest run.
    pub fn latest_coverage(db: &TenantDb) -> SapBridgeResult<Option<CoverageScorecard>> {
        Ok(Self::latest_run(db)?.map(|r| r.scorecard))
    }

    /// Loads a hydrated live domain projection (from `domain_keys::*`) for the latest run.
    pub fn load_domain_projection<T: DeserializeOwned>(
        db: &TenantDb,
        domain_key: &str,
    ) -> SapBridgeResult<Option<T>> {
        let Some(run) = Self::latest_run(db)? else {
            return Ok(None);
        };
        let payload_opt: Option<String> = db.with_reader(|conn| {
            conn.query_row(
                "SELECT payload_json FROM hana_domain_projections
                 WHERE run_id = ?1 AND domain_key = ?2 AND is_baseline = 0",
                params![&run.run_id, domain_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(ErpError::Sqlite)
        })?;
        payload_opt
            .map(|s| serde_json::from_str::<T>(&s).map_err(SapBridgeError::Json))
            .transpose()
    }

    /// Updates a live domain projection (`is_baseline = 0`) during a sandbox-isolated simulation
    /// without altering the immutable baseline snapshot (`is_baseline = 1`).
    pub fn update_live_domain_projection<T: Serialize>(
        db: &TenantDb,
        domain_key: &str,
        payload: &T,
    ) -> SapBridgeResult<()> {
        let run = Self::latest_run(db)?.ok_or_else(|| {
            SapBridgeError::Validation("no HANA sandbox run found in TenantDb".into())
        })?;
        let json_str = serde_json::to_string(payload)?;
        let now_str = format_utc(Utc::now());
        db.with_writer_tx(|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO hana_domain_projections (
                    run_id, domain_key, is_baseline, payload_json, updated_at
                 ) VALUES (?1, ?2, 0, ?3, ?4)",
                params![&run.run_id, domain_key, &json_str, &now_str],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Queries all SAP source lineage & `ZZ_*` extension records attached to `(entity_kind, entity_id)`.
    pub fn get_lineage(
        db: &TenantDb,
        entity_kind: &str,
        entity_id: &str,
    ) -> SapBridgeResult<Vec<ColumnLineageRecord>> {
        let Some(run) = Self::latest_run(db)? else {
            return Ok(Vec::new());
        };
        let kind_norm = entity_kind.trim().to_ascii_lowercase();
        let id_norm = entity_id.trim().to_string();
        db.with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT entity_kind, entity_id, sap_table, sap_key, mandt, pii_masked,
                        scaling_note, raw_columns_json, zz_extensions_json
                 FROM hana_lineage_extensions
                 WHERE run_id = ?1
                   AND (lower(entity_kind) = ?2 OR ?2 = '*')
                   AND (entity_id = ?3 OR sap_key = ?3)
                 ORDER BY sap_table ASC, sap_key ASC",
            )?;
            let rows = stmt.query_map(params![&run.run_id, &kind_norm, &id_norm], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (ek, eid, tbl, key, mandt, masked, note, raw_s, zz_s) = row?;
                out.push(ColumnLineageRecord {
                    entity_kind: ek,
                    entity_id: eid,
                    sap_table: tbl,
                    sap_key: key,
                    mandt,
                    pii_masked: masked != 0,
                    scaling_note: note,
                    raw_columns: serde_json::from_str(&raw_s)?,
                    zz_extensions: serde_json::from_str(&zz_s)?,
                });
            }
            Ok(out)
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Queries all lineage records belonging to a specific SAP table (used by coverage & H6-21 gates).
    pub fn list_lineage_for_table(
        db: &TenantDb,
        sap_table: &str,
    ) -> SapBridgeResult<Vec<ColumnLineageRecord>> {
        let Some(run) = Self::latest_run(db)? else {
            return Ok(Vec::new());
        };
        let tbl_upper = sap_table.trim().to_ascii_uppercase();
        db.with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT entity_kind, entity_id, sap_table, sap_key, mandt, pii_masked,
                        scaling_note, raw_columns_json, zz_extensions_json
                 FROM hana_lineage_extensions
                 WHERE run_id = ?1 AND upper(sap_table) = ?2
                 ORDER BY sap_key ASC",
            )?;
            let rows = stmt.query_map(params![&run.run_id, &tbl_upper], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (ek, eid, tbl, key, mandt, masked, note, raw_s, zz_s) = row?;
                out.push(ColumnLineageRecord {
                    entity_kind: ek,
                    entity_id: eid,
                    sap_table: tbl,
                    sap_key: key,
                    mandt,
                    pii_masked: masked != 0,
                    scaling_note: note,
                    raw_columns: serde_json::from_str(&raw_s)?,
                    zz_extensions: serde_json::from_str(&zz_s)?,
                });
            }
            Ok(out)
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Lists all preserved rows from a custom `Z*` or raw table (`hana_custom_tables`).
    pub fn list_custom_table_rows(
        db: &TenantDb,
        sap_table: &str,
    ) -> SapBridgeResult<Vec<CustomTableRowRecord>> {
        let Some(run) = Self::latest_run(db)? else {
            return Ok(Vec::new());
        };
        let tbl_upper = normalize_sap_table_name(sap_table);
        db.with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT sap_table, row_index, sap_key, mandt, pii_masked, columns_json
                 FROM hana_custom_tables
                 WHERE run_id = ?1 AND upper(sap_table) = ?2
                 ORDER BY row_index ASC",
            )?;
            let rows = stmt.query_map(params![&run.run_id, &tbl_upper], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (tbl, idx, key, mandt, masked, cols_s) = row?;
                out.push(CustomTableRowRecord {
                    sap_table: tbl,
                    row_index: idx.max(0) as usize,
                    sap_key: key,
                    mandt,
                    pii_masked: masked != 0,
                    columns: serde_json::from_str(&cols_s)?,
                });
            }
            Ok(out)
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Queries a paginated slice of rows from a custom `Z*` or raw preserved table (`hana_custom_tables`),
    /// returning `total_rows`, `limit`, `offset`, `rows_truncated`, and `rows`.
    pub fn query_custom_table_page(
        db: &TenantDb,
        sap_table: &str,
        limit: usize,
        offset: usize,
    ) -> SapBridgeResult<CustomTablePage> {
        let tbl_upper = normalize_sap_table_name(sap_table);
        let eff_limit = limit.clamp(1, 500);
        let Some(run) = Self::latest_run(db)? else {
            return Ok(CustomTablePage {
                sap_table: tbl_upper,
                total_rows: 0,
                limit: eff_limit,
                offset,
                rows_truncated: false,
                rows: Vec::new(),
            });
        };
        db.with_reader(|conn| {
            let total_i64: i64 = conn.query_row(
                "SELECT COUNT(*) FROM hana_custom_tables
                 WHERE run_id = ?1 AND upper(sap_table) = ?2",
                params![&run.run_id, &tbl_upper],
                |r| r.get(0),
            )?;
            let total_rows = total_i64.max(0) as usize;
            let mut stmt = conn.prepare(
                "SELECT sap_table, row_index, sap_key, mandt, pii_masked, columns_json
                 FROM hana_custom_tables
                 WHERE run_id = ?1 AND upper(sap_table) = ?2
                 ORDER BY row_index ASC
                 LIMIT ?3 OFFSET ?4",
            )?;
            let rows = stmt.query_map(
                params![&run.run_id, &tbl_upper, eff_limit as i64, offset as i64],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )?;
            let mut out = Vec::new();
            for row in rows {
                let (tbl, idx, key, mandt, masked, cols_s) = row?;
                out.push(CustomTableRowRecord {
                    sap_table: tbl,
                    row_index: idx.max(0) as usize,
                    sap_key: key,
                    mandt,
                    pii_masked: masked != 0,
                    columns: serde_json::from_str(&cols_s)?,
                });
            }
            let rows_truncated = offset + out.len() < total_rows;
            Ok(CustomTablePage {
                sap_table: tbl_upper,
                total_rows,
                limit: eff_limit,
                offset,
                rows_truncated,
                rows: out,
            })
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Returns a bounded inline preview (capped at `max_inline.min(100)` rows) of a custom table
    /// for `GET /hana/coverage` (`T3`: keeps small tables like `ZBK_ECO_REDLINE`'s 14 rows 100%
    /// inline while truncating massive raw tables cleanly with `total_rows` & `rows_truncated`).
    pub fn list_custom_table_preview(
        db: &TenantDb,
        sap_table: &str,
        max_inline: usize,
    ) -> SapBridgeResult<CustomTablePage> {
        let cap = max_inline.clamp(1, DEFAULT_CUSTOM_TABLE_INLINE_CAP);
        Self::query_custom_table_page(db, sap_table, cap, 0)
    }

    /// Full-text search across every `ZZ_*` append column and every `Z*` custom table row
    /// (e.g. `"2B201"` → `MARA.ZZ_EXPORT_ECCN`, `"XV-4401A"` → `VBAP.ZZ_TAG_NO`, `"HL-JP-88412"`, `"REDLINE"`).
    pub fn search_extensions(
        db: &TenantDb,
        query: &str,
        limit: usize,
    ) -> SapBridgeResult<Vec<ExtensionSearchHit>> {
        let Some(run) = Self::latest_run(db)? else {
            return Ok(Vec::new());
        };
        let q_lower = query.trim().to_ascii_lowercase();
        if q_lower.is_empty() {
            return Ok(Vec::new());
        }
        let like_pat = format!("%{}%", escape_like(&q_lower));
        let cap = limit.clamp(1, 500) as i64;

        db.with_reader(|conn| {
            let mut hits = Vec::new();

            // 1. Search lineage records (prioritizing ZZ_* extension matches)
            let mut stmt = conn.prepare(
                "SELECT entity_kind, entity_id, sap_table, sap_key, raw_columns_json, zz_extensions_json
                 FROM hana_lineage_extensions
                 WHERE run_id = ?1 AND search_blob LIKE ?2 ESCAPE '\\'
                 ORDER BY CASE WHEN zz_extensions_json != '{}' THEN 0 ELSE 1 END, sap_table ASC, sap_key ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![&run.run_id, &like_pat, cap], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (ek, eid, tbl, key, raw_s, zz_s) = row?;
                let raw_cols: BTreeMap<String, String> = serde_json::from_str(&raw_s)?;
                let zz_cols: BTreeMap<String, String> = serde_json::from_str(&zz_s)?;
                let (matched_field, matched_value, source_kind) = zz_cols
                    .iter()
                    .find(|(k, v)| {
                        k.to_ascii_lowercase().contains(&q_lower)
                            || v.to_ascii_lowercase().contains(&q_lower)
                    })
                    .map(|(k, v)| (k.clone(), v.clone(), "zz_column".to_string()))
                    .or_else(|| {
                        raw_cols
                            .iter()
                            .find(|(k, v)| {
                                k.to_ascii_lowercase().contains(&q_lower)
                                    || v.to_ascii_lowercase().contains(&q_lower)
                            })
                            .map(|(k, v)| (k.clone(), v.clone(), "lineage_column".to_string()))
                    })
                    .unwrap_or_else(|| (tbl.clone(), key.clone(), "lineage_column".to_string()));
                hits.push(ExtensionSearchHit {
                    source_kind,
                    sap_table: tbl,
                    entity_kind: ek,
                    entity_id: eid,
                    sap_key: key,
                    matched_field,
                    matched_value,
                    zz_extensions: zz_cols,
                    row_preview: raw_cols,
                });
            }

            // 2. Search custom Z* / raw preserved tables
            let remaining = (cap as usize).saturating_sub(hits.len());
            if remaining > 0 {
                let mut cstmt = conn.prepare(
                    "SELECT sap_table, sap_key, columns_json
                     FROM hana_custom_tables
                     WHERE run_id = ?1 AND search_blob LIKE ?2 ESCAPE '\\'
                     ORDER BY sap_table ASC, row_index ASC
                     LIMIT ?3",
                )?;
                let crows = cstmt.query_map(params![&run.run_id, &like_pat, remaining as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?;
                for row in crows {
                    let (tbl, key, cols_s) = row?;
                    let cols: BTreeMap<String, String> = serde_json::from_str(&cols_s)?;
                    let (matched_field, matched_value) = cols
                        .iter()
                        .find(|(k, v)| {
                            k.to_ascii_lowercase().contains(&q_lower)
                                || v.to_ascii_lowercase().contains(&q_lower)
                        })
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .unwrap_or_else(|| (tbl.clone(), key.clone()));
                    hits.push(ExtensionSearchHit {
                        source_kind: "custom_table".to_string(),
                        sap_table: tbl.clone(),
                        entity_kind: "custom_table".to_string(),
                        entity_id: format!("{tbl}:{key}"),
                        sap_key: key,
                        matched_field,
                        matched_value,
                        zz_extensions: BTreeMap::new(),
                        row_preview: cols,
                    });
                }
            }
            Ok(hits)
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Records a local sandbox-isolated mutation (never touches HANA source) so
    /// `compare_vs_source` surfaces exact local deltas and `reset_to_snapshot` can revert cleanly.
    #[allow(clippy::too_many_arguments)]
    pub fn record_sandbox_delta(
        db: &TenantDb,
        entity_kind: impl Into<String>,
        entity_id: impl Into<String>,
        action: impl Into<String>,
        summary: impl Into<String>,
        before_json: Value,
        after_json: Value,
        actor_id: impl Into<String>,
    ) -> SapBridgeResult<SandboxDelta> {
        let run = Self::latest_run(db)?.ok_or_else(|| {
            SapBridgeError::Validation("no HANA sandbox run found to attach delta".into())
        })?;
        let delta = SandboxDelta {
            delta_id: format!("DELTA-{}", uuid::Uuid::now_v7()),
            run_id: run.run_id,
            entity_kind: entity_kind.into(),
            entity_id: entity_id.into(),
            action: action.into(),
            summary: summary.into(),
            before_json,
            after_json,
            actor_id: actor_id.into(),
            created_at: Utc::now(),
        };
        let before_s = serde_json::to_string(&delta.before_json)?;
        let after_s = serde_json::to_string(&delta.after_json)?;
        let created_s = format_utc(delta.created_at);
        db.with_writer_tx(|tx| {
            tx.execute(
                "INSERT INTO hana_sandbox_deltas (
                    delta_id, run_id, entity_kind, entity_id, action, summary,
                    before_json, after_json, actor_id, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    &delta.delta_id,
                    &delta.run_id,
                    &delta.entity_kind,
                    &delta.entity_id,
                    &delta.action,
                    &delta.summary,
                    &before_s,
                    &after_s,
                    &delta.actor_id,
                    &created_s,
                ],
            )?;
            Ok(())
        })?;
        Ok(delta)
    }

    /// Lists all active local sandbox deltas since the latest HANA baseline snapshot.
    pub fn list_sandbox_deltas(db: &TenantDb) -> SapBridgeResult<Vec<SandboxDelta>> {
        let Some(run) = Self::latest_run(db)? else {
            return Ok(Vec::new());
        };
        db.with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT delta_id, run_id, entity_kind, entity_id, action, summary,
                        before_json, after_json, actor_id, created_at
                 FROM hana_sandbox_deltas
                 WHERE run_id = ?1
                 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map(params![&run.run_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, run_id, ek, eid, act, sum, bef, aft, actor, created) = row?;
                out.push(SandboxDelta {
                    delta_id: id,
                    run_id,
                    entity_kind: ek,
                    entity_id: eid,
                    action: act,
                    summary: sum,
                    before_json: serde_json::from_str(&bef)?,
                    after_json: serde_json::from_str(&aft)?,
                    actor_id: actor,
                    created_at: parse_utc(&created).map_err(|e| ErpError::Storage(e.to_string()))?,
                });
            }
            Ok(out)
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Computes live sandbox aggregates directly from canonical `TenantDb` stores (`EventStore`
    /// journals, `MasterStore` POs & SOs, `proj_stock_positions` on-hand qty).
    fn compute_live_sandbox_aggregates(
        db: &TenantDb,
    ) -> SapBridgeResult<LiveSandboxAggregates> {
        db.with_reader(|conn| {
            // 1. Live EventStore journal debits & credits per (ledger, company)
            let mut gl_by_ledger_co: BTreeMap<String, (String, Decimal, Decimal)> = BTreeMap::new();
            {
                let mut stmt = conn.prepare(
                    "SELECT payload_json FROM events WHERE aggregate_type = 'journal' ORDER BY seq ASC",
                )?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                for r in rows {
                    let payload = r?;
                    let Ok(je) = serde_json::from_str::<JournalEntry>(&payload) else {
                        continue;
                    };
                    let ledger = je.ledger().to_string();
                    let co = je.company.as_str().to_string();
                    let key = format!("{ledger}:{co}");
                    let ccy = je
                        .lines
                        .first()
                        .map(|l| l.functional_currency.as_str().to_string())
                        .unwrap_or_else(|| "USD".to_string());
                    let entry = gl_by_ledger_co
                        .entry(key)
                        .or_insert_with(|| (ccy, Decimal::ZERO, Decimal::ZERO));
                    for line in &je.lines {
                        entry.1 += line.functional_debit;
                        entry.2 += line.functional_credit;
                    }
                }
            }

            // 2. Live MasterStore PurchaseOrder totals by currency (paginated over all POs)
            let mut po_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
            let mut po_offset = 0usize;
            loop {
                let q = ListQuery {
                    limit: Some(500),
                    offset: po_offset,
                    ..Default::default()
                };
                match MasterStore::list::<PurchaseOrderRecord>(conn, &q) {
                    Ok(page) => {
                        let fetched = page.items.len();
                        for env in page.items {
                            let po = env.data;
                            let po_sum: Decimal = po
                                .lines
                                .iter()
                                .map(|l| (l.qty_ordered * l.unit_cost).round_dp(po.currency.minor_units()))
                                .sum();
                            *po_by_ccy
                                .entry(po.currency.as_str().to_string())
                                .or_insert(Decimal::ZERO) += po_sum;
                        }
                        if fetched < 500 {
                            break;
                        }
                        po_offset += fetched;
                    }
                    Err(_) => break,
                }
            }

            // 3. Live MasterStore SalesOrder totals by currency (paginated over all SOs)
            let mut so_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
            let mut so_offset = 0usize;
            loop {
                let q = ListQuery {
                    limit: Some(500),
                    offset: so_offset,
                    ..Default::default()
                };
                match MasterStore::list::<SalesOrderRecord>(conn, &q) {
                    Ok(page) => {
                        let fetched = page.items.len();
                        for env in page.items {
                            let so = env.data;
                            let so_sum: Decimal = so
                                .lines
                                .iter()
                                .map(|l| (l.qty_ordered * l.unit_price).round_dp(so.currency.minor_units()))
                                .sum();
                            *so_by_ccy
                                .entry(so.currency.as_str().to_string())
                                .or_insert(Decimal::ZERO) += so_sum;
                        }
                        if fetched < 500 {
                            break;
                        }
                        so_offset += fetched;
                    }
                    Err(_) => break,
                }
            }

            // 4. Live proj_stock_positions on-hand qty per company
            let mut stock_qty_by_co: BTreeMap<String, Decimal> = BTreeMap::new();
            {
                let exists: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='proj_stock_positions'",
                    [],
                    |r| r.get(0),
                )?;
                if exists > 0 {
                    let mut stmt = conn.prepare(
                        "SELECT company, qty_str FROM proj_stock_positions",
                    )?;
                    let rows = stmt.query_map([], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })?;
                    for r in rows {
                        let (co, qty_s) = r?;
                        let qty = qty_s.parse::<Decimal>().unwrap_or(Decimal::ZERO);
                        *stock_qty_by_co.entry(co).or_insert(Decimal::ZERO) += qty;
                    }
                }
            }

            Ok(LiveSandboxAggregates {
                gl_by_ledger_co,
                po_by_ccy,
                so_by_ccy,
                stock_qty_by_co,
            })
        })
        .map_err(SapBridgeError::Erp)
    }

    /// Re-queries a live read-only [`HanaSqlSource`] for baseline SAP aggregates (`ACDOCA`,
    /// active `EKKO`/`EKPO`, active `VBAK`/`VBAP`, and stock buckets `MARD`/`MCHB`/`MSKA`/`MSLB`/`MKOL`)
    /// and reconciles them against LIVE `TenantDb` stores (`EventStore`, `MasterStore`,
    /// `proj_stock_positions`).
    ///
    /// Emits real nonzero variance whenever either the sandbox or the source has diverged — zero
    /// copied `source == sandbox` fakes and zero hardcoded company/document labels.
    pub fn compare_vs_source_live<S: HanaSqlSource + ?Sized>(
        db: &TenantDb,
        source: &S,
    ) -> SapBridgeResult<SourceCompareReport> {
        let run = Self::latest_run(db)?.ok_or_else(|| {
            SapBridgeError::Validation("no HANA sandbox run found in TenantDb".into())
        })?;
        let deltas = Self::list_sandbox_deltas(db)?;
        let live_sbx = Self::compute_live_sandbox_aggregates(db)?;

        let avail: BTreeSet<String> = source
            .list_tables()?
            .into_iter()
            .map(|t| normalize_sap_table_name(&t))
            .collect();
        let read_opt = |name: &str| -> SapBridgeResult<Vec<HanaRow>> {
            if !avail.contains(name) {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            source.query_rows_chunked(name, Some(&run.mandt), DEFAULT_HANA_CHUNK_SIZE, &mut |batch| {
                out.extend(batch);
                Ok(())
            })?;
            Ok(out)
        };

        let t001 = read_opt("T001")?;
        let t001k = read_opt("T001K")?;
        let t001w = read_opt("T001W")?;
        let t001l = read_opt("T001L")?;
        let t141 = read_opt("T141")?;
        let mut topo = SapOrgTopology::from_tables(&t001, &t001k, &t001w, &t001l, &t141)?;
        topo.enrich_tvko(&read_opt("TVKO")?);
        let tcurx = TcurxTable::from_rows(&read_opt("TCURX")?);

        // 1. Live source ACDOCA balanced document debits per (RLDNR, RBUKRS)
        let mut src_acdoca_docs: BTreeMap<(String, String, String, String), (Currency, Decimal, Decimal, bool)> =
            BTreeMap::new();
        if avail.contains("ACDOCA") {
            source.query_rows_chunked("ACDOCA", Some(&run.mandt), DEFAULT_HANA_CHUNK_SIZE, &mut |batch| {
                for r in batch {
                    let rldnr = r
                        .get("RLDNR")
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("0L")
                        .to_string();
                    let rbukrs = r.get("RBUKRS").map(|s| s.trim()).unwrap_or("").to_string();
                    let gjahr = r.get("GJAHR").map(|s| s.trim()).unwrap_or("").to_string();
                    let belnr = r.get("BELNR").map(|s| s.trim()).unwrap_or("").to_string();
                    if rbukrs.is_empty() || belnr.is_empty() {
                        continue;
                    }
                    let bstat = r
                        .get("BSTAT")
                        .map(|s| s.trim().to_ascii_uppercase())
                        .unwrap_or_default();
                    let poper_raw = r.get("POPER").map(|s| s.trim()).unwrap_or("");
                    let is_poper_zero = !poper_raw.is_empty() && poper_raw.trim_start_matches('0').is_empty();
                    let is_stat_or_cf = is_poper_zero || matches!(bstat.as_str(), "C" | "S" | "M" | "U");
                    let co = bomcad_erp_core::CompanyCode::new(&rbukrs);
                    let rhcur = Currency::new(r.get("RHCUR").map(String::as_str).unwrap_or(""))
                        .unwrap_or_else(|_| topo.currency_for_company(&co));
                    let hsl = tcurx
                        .scale_str(r.get("HSL").map(String::as_str).unwrap_or("0"), rhcur)?
                        .scaled_amount;
                    let entry = src_acdoca_docs
                        .entry((rldnr, rbukrs, gjahr, belnr))
                        .or_insert((rhcur, Decimal::ZERO, Decimal::ZERO, false));
                    if is_stat_or_cf {
                        entry.3 = true;
                    }
                    if hsl >= Decimal::ZERO {
                        entry.1 += hsl;
                    } else {
                        entry.2 += -hsl;
                    }
                }
                Ok(())
            })?;
        }
        let mut src_gl_by_key: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
        for ((rldnr, rbukrs, _, _), (ccy, dr, cr, is_stat_or_cf)) in src_acdoca_docs {
            if is_stat_or_cf && dr != cr {
                continue;
            }
            let key = format!("{rldnr}:{rbukrs}");
            let entry = src_gl_by_key
                .entry(key)
                .or_insert_with(|| (ccy.as_str().to_string(), Decimal::ZERO));
            entry.1 += dr;
        }

        // 2. Live source active EKPO net totals by currency
        let mut ekko_meta: BTreeMap<String, (Currency, bool)> = BTreeMap::new();
        for r in read_opt("EKKO")? {
            let ebeln = r.get("EBELN").map(|s| s.trim()).unwrap_or("").to_string();
            if ebeln.is_empty() {
                continue;
            }
            let bukrs = r.get("BUKRS").map(|s| s.trim()).unwrap_or("");
            let co = bomcad_erp_core::CompanyCode::new(bukrs);
            let waers = Currency::new(r.get("WAERS").map(String::as_str).unwrap_or(""))
                .unwrap_or_else(|_| topo.currency_for_company(&co));
            let deleted = r
                .get("LOEKZ")
                .map(|s| s.trim().eq_ignore_ascii_case("L") || s.trim().eq_ignore_ascii_case("X"))
                .unwrap_or(false);
            ekko_meta.insert(ebeln, (waers, deleted));
        }
        let mut src_po_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
        for r in read_opt("EKPO")? {
            let ebeln = r.get("EBELN").map(|s| s.trim()).unwrap_or("");
            let Some(&(waers, hdr_del)) = ekko_meta.get(ebeln) else {
                continue;
            };
            let line_del = r
                .get("LOEKZ")
                .map(|s| s.trim().eq_ignore_ascii_case("L") || s.trim().eq_ignore_ascii_case("X"))
                .unwrap_or(false);
            if hdr_del || line_del {
                continue;
            }
            let qty = parse_sap_decimal(r.get("MENGE").map(String::as_str).unwrap_or("0"))?;
            let peinh = parse_sap_decimal(r.get("PEINH").map(String::as_str).unwrap_or("1"))
                .unwrap_or(Decimal::ONE);
            let netpr = tcurx
                .scale_str(r.get("NETPR").map(String::as_str).unwrap_or("0"), waers)?
                .scaled_amount;
            let unit_price = normalize_price_per_unit(netpr, peinh)?;
            let line_total = (qty * unit_price).round_dp(waers.minor_units());
            *src_po_by_ccy
                .entry(waers.as_str().to_string())
                .or_insert(Decimal::ZERO) += line_total;
        }

        // 3. Live source active VBAP net totals by currency
        let mut vbak_active: BTreeMap<String, Currency> = BTreeMap::new();
        for r in read_opt("VBAK")? {
            let vbeln = r.get("VBELN").map(|s| s.trim()).unwrap_or("").to_string();
            let auart = r
                .get("AUART")
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            if vbeln.is_empty() || matches!(auart.as_str(), "RE" | "CR" | "G" | "WK1") {
                continue;
            }
            let vkorg = r.get("VKORG").map(|s| s.trim()).unwrap_or("");
            let bukrs_vf = r.get("BUKRS_VF").map(|s| s.trim());
            let co = topo.company_for_sales_org(vkorg, bukrs_vf);
            let waerk = Currency::new(r.get("WAERK").map(String::as_str).unwrap_or(""))
                .unwrap_or_else(|_| topo.currency_for_company(&co));
            vbak_active.insert(vbeln, waerk);
        }
        let mut src_so_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
        for r in read_opt("VBAP")? {
            let vbeln = r.get("VBELN").map(|s| s.trim()).unwrap_or("");
            let Some(&waerk) = vbak_active.get(vbeln) else {
                continue;
            };
            let abgru = r.get("ABGRU").map(|s| s.trim()).unwrap_or("");
            if !abgru.is_empty() {
                continue;
            }
            let netwr = tcurx
                .scale_str(r.get("NETWR").map(String::as_str).unwrap_or("0"), waerk)?
                .scaled_amount;
            *src_so_by_ccy
                .entry(waerk.as_str().to_string())
                .or_insert(Decimal::ZERO) += netwr;
        }

        // 4. Live source stock totals by company
        let mut src_stock_by_co: BTreeMap<String, Decimal> = BTreeMap::new();
        let mchb_rows = read_opt("MCHB")?;
        let mut batched_labst: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut batched_insme: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut batched_speme: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut batched_retme: BTreeSet<(String, String, String)> = BTreeSet::new();
        for r in &mchb_rows {
            let matnr = crate::hana::basis::strip_alpha_zeros(r.get("MATNR").map(String::as_str).unwrap_or(""));
            let werks = r.get("WERKS").map(|s| s.trim()).unwrap_or("").to_string();
            let lgort = r.get("LGORT").map(|s| s.trim()).unwrap_or("").to_string();
            let clabs = parse_sap_decimal(r.get("CLABS").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO);
            let cinsm = parse_sap_decimal(r.get("CINSM").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO);
            let cspem = parse_sap_decimal(r.get("CSPEM").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO);
            let cretm = parse_sap_decimal(r.get("CRETM").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO);
            let q = clabs + cinsm + cspem + cretm;
            if !matnr.is_empty() {
                let k = (matnr, werks.clone(), lgort);
                if clabs > Decimal::ZERO {
                    batched_labst.insert(k.clone());
                }
                if cinsm > Decimal::ZERO {
                    batched_insme.insert(k.clone());
                }
                if cspem > Decimal::ZERO {
                    batched_speme.insert(k.clone());
                }
                if cretm > Decimal::ZERO {
                    batched_retme.insert(k);
                }
            }
            if q > Decimal::ZERO
                && let Some(co) = topo.company_for_plant(&werks)
            {
                *src_stock_by_co.entry(co.as_str().to_string()).or_insert(Decimal::ZERO) += q;
            }
        }
        let mut mard_umlme_keys: BTreeSet<(String, String)> = BTreeSet::new();
        for r in read_opt("MARD")? {
            let matnr = crate::hana::basis::strip_alpha_zeros(r.get("MATNR").map(String::as_str).unwrap_or(""));
            let werks = r.get("WERKS").map(|s| s.trim()).unwrap_or("").to_string();
            let lgort = r.get("LGORT").map(|s| s.trim()).unwrap_or("").to_string();
            if matnr.is_empty() || werks.is_empty() {
                continue;
            }
            let k = (matnr.clone(), werks.clone(), lgort);
            let labst = if batched_labst.contains(&k) {
                Decimal::ZERO
            } else {
                parse_sap_decimal(r.get("LABST").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO)
            };
            let insme = if batched_insme.contains(&k) {
                Decimal::ZERO
            } else {
                parse_sap_decimal(r.get("INSME").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO)
            };
            let speme = if batched_speme.contains(&k) {
                Decimal::ZERO
            } else {
                parse_sap_decimal(r.get("SPEME").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO)
            };
            let retme = if batched_retme.contains(&k) {
                Decimal::ZERO
            } else {
                parse_sap_decimal(r.get("RETME").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO)
            };
            let umlme = parse_sap_decimal(r.get("UMLME").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO);
            if umlme > Decimal::ZERO {
                mard_umlme_keys.insert((matnr, werks.clone()));
            }
            let q = labst + insme + speme + retme + umlme;
            if q > Decimal::ZERO
                && let Some(co) = topo.company_for_plant(&werks)
            {
                *src_stock_by_co.entry(co.as_str().to_string()).or_insert(Decimal::ZERO) += q;
            }
        }
        for r in read_opt("MARC")? {
            let matnr = crate::hana::basis::strip_alpha_zeros(r.get("MATNR").map(String::as_str).unwrap_or(""));
            let werks = r.get("WERKS").map(|s| s.trim()).unwrap_or("").to_string();
            if matnr.is_empty() || werks.is_empty() || mard_umlme_keys.contains(&(matnr, werks.clone())) {
                continue;
            }
            let trame = parse_sap_decimal(r.get("TRAME").map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO);
            if trame > Decimal::ZERO
                && let Some(co) = topo.company_for_plant(&werks)
            {
                *src_stock_by_co.entry(co.as_str().to_string()).or_insert(Decimal::ZERO) += trame;
            }
        }
        for (tbl, cols) in [
            ("MSLB", &["LBLAB", "LBINS"][..]),
            ("MSKA", &["KALAB", "KAINS", "KASPE"][..]),
            ("MKOL", &["SLABS", "SINSM", "SSPEM"][..]),
        ] {
            for r in read_opt(tbl)? {
                let werks = r.get("WERKS").map(|s| s.trim()).unwrap_or("");
                let q: Decimal = cols
                    .iter()
                    .map(|c| parse_sap_decimal(r.get(*c).map(String::as_str).unwrap_or("0")).unwrap_or(Decimal::ZERO))
                    .sum();
                if q > Decimal::ZERO
                    && let Some(co) = topo.company_for_plant(werks)
                {
                    *src_stock_by_co.entry(co.as_str().to_string()).or_insert(Decimal::ZERO) += q;
                }
            }
        }

        let parity_checks = build_parity_checks(
            &src_gl_by_key,
            &src_po_by_ccy,
            &src_so_by_ccy,
            &src_stock_by_co,
            &live_sbx,
            true,
        );
        let ingestion_variance_zero = parity_checks.iter().all(|c| c.passed);
        Ok(SourceCompareReport {
            run_id: run.run_id,
            sandbox_id: run.sandbox_id,
            source_label: source.source_label(),
            mandt: run.mandt,
            ingestion_variance_zero,
            parity_checks,
            local_delta_count: deltas.len(),
            local_deltas: deltas,
        })
    }

    /// Reconciles the latest ingestion baseline checksums against LIVE `TenantDb` stores
    /// (`EventStore` journals, `MasterStore` POs & SOs, `proj_stock_positions`) and reports
    /// exact real variance + local what-if deltas. Use [`Self::compare_vs_source_live`] when a
    /// live [`HanaSqlSource`] handle is available to re-query the source database directly.
    pub fn compare_vs_source(db: &TenantDb) -> SapBridgeResult<SourceCompareReport> {
        let run = Self::latest_run(db)?.ok_or_else(|| {
            SapBridgeError::Validation("no HANA sandbox run found in TenantDb".into())
        })?;
        let deltas = Self::list_sandbox_deltas(db)?;
        let live_sbx = Self::compute_live_sandbox_aggregates(db)?;

        let mut base_gl_by_key: BTreeMap<String, (String, Decimal)> = BTreeMap::new();
        for (key, chk) in &run.checksums.acdoca_by_ledger_company {
            base_gl_by_key.insert(key.clone(), (chk.currency.clone(), chk.total_debit));
        }
        let mut base_po_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
        for (ccy, total_s) in &run.checksums.po_net_total_by_currency {
            base_po_by_ccy.insert(ccy.clone(), total_s.parse::<Decimal>().unwrap_or(Decimal::ZERO));
        }
        let mut base_so_by_ccy: BTreeMap<String, Decimal> = BTreeMap::new();
        for (ccy, total_s) in &run.checksums.so_net_total_by_currency {
            base_so_by_ccy.insert(ccy.clone(), total_s.parse::<Decimal>().unwrap_or(Decimal::ZERO));
        }
        let mut base_stock_by_co: BTreeMap<String, Decimal> = BTreeMap::new();
        for (key, qty_s) in &run.checksums.stock_qty_by_company_bucket {
            let co = key.split(':').next().unwrap_or(key).to_string();
            let q = qty_s.parse::<Decimal>().unwrap_or(Decimal::ZERO);
            *base_stock_by_co.entry(co).or_insert(Decimal::ZERO) += q;
        }

        let parity_checks = build_parity_checks(
            &base_gl_by_key,
            &base_po_by_ccy,
            &base_so_by_ccy,
            &base_stock_by_co,
            &live_sbx,
            false,
        );
        let ingestion_variance_zero = parity_checks.iter().all(|c| c.passed);
        Ok(SourceCompareReport {
            run_id: run.run_id,
            sandbox_id: run.sandbox_id,
            source_label: run.source_label,
            mandt: run.mandt,
            ingestion_variance_zero,
            parity_checks,
            local_delta_count: deltas.len(),
            local_deltas: deltas,
        })
    }

    /// Atomically rolls back ALL THREE stores to the immutable HANA ingestion baseline:
    /// 1. `HanaSandboxStore`: clears `hana_sandbox_deltas` and restores all live `hana_domain_projections`
    /// 2. `MasterStore`: restores `master_entities` & `master_accounts` from `hana_baseline_master_snapshot`
    /// 3. `EventStore`: deletes post-baseline events (`seq > baseline_max_seq`) and rebuilds `proj_*`
    ///
    /// Returns the count of reverted local sandbox deltas (backwards-compatible with Gate 6).
    pub fn reset_to_snapshot(db: &TenantDb) -> SapBridgeResult<usize> {
        Ok(Self::reset_to_snapshot_detailed(db)?.reverted_delta_count)
    }

    /// Full multi-store snapshot reset returning detailed rollback counts across all 3 stores.
    pub fn reset_to_snapshot_detailed(db: &TenantDb) -> SapBridgeResult<ResetSnapshotReport> {
        let meta = Self::latest_run_meta(db)?.ok_or_else(|| {
            SapBridgeError::Validation("no HANA sandbox run found to reset".into())
        })?;
        let run = &meta.report;
        let baseline_max_seq = meta.baseline_max_seq;
        let now_str = format_utc(Utc::now());

        let report = db.with_writer_tx(|tx| {
            // 1. Clear HANA sandbox deltas & restore all live domain projections from baseline
            let reverted_delta_count = tx.execute(
                "DELETE FROM hana_sandbox_deltas WHERE run_id = ?1",
                params![&run.run_id],
            )?;
            let mut restored_domain_projections = 0usize;
            for key in domain_keys::ALL {
                let baseline: Option<String> = tx
                    .query_row(
                        "SELECT payload_json FROM hana_domain_projections
                         WHERE run_id = ?1 AND domain_key = ?2 AND is_baseline = 1",
                        params![&run.run_id, key],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(payload_json) = baseline {
                    tx.execute(
                        "INSERT OR REPLACE INTO hana_domain_projections (
                            run_id, domain_key, is_baseline, payload_json, updated_at
                         ) VALUES (?1, ?2, 0, ?3, ?4)",
                        params![&run.run_id, key, &payload_json, &now_str],
                    )?;
                    restored_domain_projections += 1;
                }
            }

            // 2. Restore MasterStore (master_entities + master_accounts) from baseline snapshot
            let has_snap = !TenantDb::load_hana_baseline_master_snapshot_in_tx(
                tx,
                &run.sandbox_id,
                None,
            )?
            .is_empty();
            let restored_master_rows = if has_snap {
                TenantDb::restore_hana_baseline_master_snapshot_in_tx(tx, &run.sandbox_id)?
            } else {
                0
            };

            // 3. Roll back EventStore delta events appended after baseline_max_seq & rebuild proj_*
            let reverted_event_count = if baseline_max_seq > 0 {
                let deleted_ev = tx.execute(
                    "DELETE FROM events WHERE seq > ?1",
                    params![baseline_max_seq],
                )?;
                if deleted_ev > 0 {
                    TenantDb::rebuild_projections_in_tx(tx)?;
                }
                deleted_ev
            } else {
                0
            };

            Ok(ResetSnapshotReport {
                reverted_delta_count,
                reverted_event_count,
                restored_master_rows,
                restored_domain_projections,
            })
        })?;

        Ok(report)
    }
}

struct LiveSandboxAggregates {
    gl_by_ledger_co: BTreeMap<String, (String, Decimal, Decimal)>,
    po_by_ccy: BTreeMap<String, Decimal>,
    so_by_ccy: BTreeMap<String, Decimal>,
    stock_qty_by_co: BTreeMap<String, Decimal>,
}

fn build_parity_checks(
    src_gl: &BTreeMap<String, (String, Decimal)>,
    src_po: &BTreeMap<String, Decimal>,
    src_so: &BTreeMap<String, Decimal>,
    src_stock: &BTreeMap<String, Decimal>,
    live: &LiveSandboxAggregates,
    is_live_source_query: bool,
) -> Vec<SourceParityCheck> {
    let tag = if is_live_source_query { "Live Source" } else { "Baseline" };
    let mut checks = Vec::new();

    // 1. ACDOCA per (RLDNR:RBUKRS) debit parity vs live EventStore
    let gl_keys: BTreeSet<String> = src_gl
        .keys()
        .chain(live.gl_by_ledger_co.keys())
        .cloned()
        .collect();
    for key in gl_keys {
        let (ccy, src_dr) = src_gl
            .get(&key)
            .cloned()
            .unwrap_or_else(|| {
                let c = live
                    .gl_by_ledger_co
                    .get(&key)
                    .map(|(c, _, _)| c.clone())
                    .unwrap_or_else(|| "USD".to_string());
                (c, Decimal::ZERO)
            });
        let (_, sbx_dr, sbx_cr) = live
            .gl_by_ledger_co
            .get(&key)
            .cloned()
            .unwrap_or((ccy.clone(), Decimal::ZERO, Decimal::ZERO));
        let variance = (sbx_dr - src_dr).normalize();
        let balanced = (sbx_dr - sbx_cr).is_zero();
        checks.push(SourceParityCheck {
            metric: format!("ACDOCA {key} GL Debit Parity ({tag})"),
            currency: Some(ccy),
            source_value: src_dr.normalize().to_string(),
            sandbox_value: sbx_dr.normalize().to_string(),
            variance: variance.to_string(),
            passed: variance.is_zero() && balanced,
        });
    }

    // 2. EKPO Active Purchase Orders total per currency
    let po_ccys: BTreeSet<String> = src_po
        .keys()
        .chain(live.po_by_ccy.keys())
        .cloned()
        .collect();
    for ccy in po_ccys {
        let src_val = src_po.get(&ccy).copied().unwrap_or(Decimal::ZERO);
        let sbx_val = live.po_by_ccy.get(&ccy).copied().unwrap_or(Decimal::ZERO);
        let variance = (sbx_val - src_val).normalize();
        checks.push(SourceParityCheck {
            metric: format!("EKPO Active Purchase Orders ({ccy}, {tag})"),
            currency: Some(ccy),
            source_value: src_val.normalize().to_string(),
            sandbox_value: sbx_val.normalize().to_string(),
            variance: variance.to_string(),
            passed: variance.is_zero(),
        });
    }

    // 3. VBAP Active Sales Orders total per currency
    let so_ccys: BTreeSet<String> = src_so
        .keys()
        .chain(live.so_by_ccy.keys())
        .cloned()
        .collect();
    for ccy in so_ccys {
        let src_val = src_so.get(&ccy).copied().unwrap_or(Decimal::ZERO);
        let sbx_val = live.so_by_ccy.get(&ccy).copied().unwrap_or(Decimal::ZERO);
        let variance = (sbx_val - src_val).normalize();
        checks.push(SourceParityCheck {
            metric: format!("VBAP Active Sales Orders ({ccy}, {tag})"),
            currency: Some(ccy),
            source_value: src_val.normalize().to_string(),
            sandbox_value: sbx_val.normalize().to_string(),
            variance: variance.to_string(),
            passed: variance.is_zero(),
        });
    }

    // 4. Stock on-hand quantity per company
    let stock_cos: BTreeSet<String> = src_stock
        .keys()
        .chain(live.stock_qty_by_co.keys())
        .cloned()
        .collect();
    for co in stock_cos {
        let src_qty = src_stock.get(&co).copied().unwrap_or(Decimal::ZERO);
        let sbx_qty = live.stock_qty_by_co.get(&co).copied().unwrap_or(Decimal::ZERO);
        let variance = (sbx_qty - src_qty).normalize();
        checks.push(SourceParityCheck {
            metric: format!("Stock On-Hand Qty Company {co} ({tag})"),
            currency: None,
            source_value: src_qty.normalize().to_string(),
            sandbox_value: sbx_qty.normalize().to_string(),
            variance: variance.to_string(),
            passed: variance.is_zero(),
        });
    }

    checks
}
