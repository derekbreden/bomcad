//! Concurrent SQLite WAL connection pool (`TenantDb`) with RAII read-connection checkout,
//! private file/directory hygiene, atomic CQRS materialized projections, and JSONL audit log I/O.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

use bomcad_erp_core::{
    Checkpoint, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventId, EventStore,
    FiscalPeriod, UpcasterRegistry,
};

use crate::migrations::{apply_custom_migration, run_migrations};
use crate::projections::{
    BankLineRow, CadFitRuleRow, CadFitRunRow, CompanyProjectionRow, DocumentRow, DrawingBalloonRow,
    EcoChecklistItemRow, EcoCommentRow, EcoRow, EcoSignoffRow, EcoWorkflowRow,
    FilePdmFieldsUpdate, GlBalanceRow, GlEntryRow, HanaBaselineSnapshotRow, MrpExceptionTriageRow,
    MrpPirRow, MrpQuotaArrangementRow, MrpSourceListRow, PlannedOrderRow, PmOutageRow, ProposalRow,
    PurchaseOrderProjRow, RequisitionProjRow, SalesOrderProjRow, StoRow, StockPositionRow,
    TenantFileRow, TenantHealthStats, WebhookIdempotencyRow, WorkOrderProjRow,
    capture_hana_baseline_master_snapshot, delete_cad_fit_rule_row, delete_drawing_balloon_row,
    delete_eco_checklist_item_row, delete_eco_workflow_row, insert_cad_fit_run_row,
    insert_eco_comment_row, insert_eco_signoff_row, insert_tenant_file_row,
    insert_webhook_idempotency, project_event_in_tx, read_bank_lines, read_cad_fit_rules,
    read_cad_fit_runs, read_company_projections, read_documents, read_drawing_balloons,
    read_eco_by_id, read_eco_checklist_items, read_eco_comments, read_eco_signoffs,
    read_eco_workflow_by_id, read_eco_workflows, read_ecos, read_gl_balances, read_gl_entries,
    read_hana_baseline_snapshot, read_health_stats, read_known_companies,
    read_mrp_exception_triage, read_mrp_pirs, read_mrp_quotas, read_mrp_source_lists,
    read_planned_orders, read_pm_outages, read_proposals, read_purchase_orders, read_requisitions,
    read_sales_orders, read_sto_by_id, read_stock_positions, read_stos, read_tenant_file_by_id,
    read_tenant_file_by_sha256, read_tenant_file_history, read_tenant_files,
    read_tenant_files_for_entity, read_webhook_idempotency, read_work_orders,
    rebuild_all_projections_in_tx, restore_hana_baseline_master_snapshot, row_to_event,
    save_hana_baseline_snapshot_rows, update_tenant_file_pdm_fields, update_webhook_idempotency,
    upsert_cad_fit_rule_row, upsert_drawing_balloon_row, upsert_eco_checklist_item_row,
    upsert_eco_row, upsert_eco_workflow_row, upsert_mrp_exception_triage_row, upsert_mrp_pir_row,
    upsert_mrp_quota_row, upsert_mrp_source_list_row, upsert_sto_row,
};

/// Default number of concurrent `SQLITE_OPEN_READ_ONLY` WAL reader connections per tenant database.
pub const DEFAULT_READER_POOL_SIZE: usize = 6;
/// Minimum allowed reader pool size for file-backed databases.
pub const MIN_READER_POOL_SIZE: usize = 1;
/// Maximum allowed reader pool size for file-backed databases.
pub const MAX_READER_POOL_SIZE: usize = 32;

const BUSY_TIMEOUT_MS: u64 = 5_000;

enum ReaderPool {
    FileBacked {
        conns: Mutex<Vec<Connection>>,
        available: Condvar,
        size: usize,
    },
    InMemoryShared,
}

/// RAII guard for a checked-out read-only SQLite WAL connection.
///
/// For file-backed databases, dropping this guard returns the connection to the reader pool
/// and wakes a waiting reader without ever acquiring the writer lock. For `:memory:` databases,
/// it gracefully shares the single in-memory connection.
pub struct ReadConnGuard<'a> {
    inner: ReadConnGuardInner<'a>,
}

enum ReadConnGuardInner<'a> {
    Pooled {
        db: &'a TenantDb,
        conn: Option<Connection>,
    },
    InMemory(MutexGuard<'a, Connection>),
}

impl Deref for ReadConnGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        match &self.inner {
            ReadConnGuardInner::Pooled { conn, .. } => conn
                .as_ref()
                .expect("pooled reader connection present while guard is alive"),
            ReadConnGuardInner::InMemory(guard) => guard,
        }
    }
}

impl Drop for ReadConnGuard<'_> {
    fn drop(&mut self) {
        if let ReadConnGuardInner::Pooled { db, conn } = &mut self.inner
            && let Some(c) = conn.take()
            && let ReaderPool::FileBacked {
                conns, available, ..
            } = &db.readers
        {
            let mut pool = conns.lock().unwrap_or_else(|e| e.into_inner());
            pool.push(c);
            available.notify_one();
        }
    }
}

/// Database-per-tenant ACID SQLite WAL pool with atomic CQRS materialized projections.
///
/// - **Writer**: single serialized read-write WAL connection (`journal_mode=WAL`,
///   `busy_timeout=5000`, `foreign_keys=ON`, `synchronous=FULL`).
/// - **Readers**: pool of `SQLITE_OPEN_READ_ONLY` WAL connections checked out via RAII
///   [`ReadConnGuard`] for true concurrent reads with zero writer contention.
/// - **Security**: enforces `0o700` directory permissions, `0o600` file permissions on
///   `.sqlite` / `-wal` / `-shm`, and refuses symlinks on open or create.
pub struct TenantDb {
    path: Option<PathBuf>,
    writer: Mutex<Connection>,
    readers: ReaderPool,
    upcasters: UpcasterRegistry,
}

impl TenantDb {
    /// Opens an existing file-backed tenant SQLite database strictly read-only (`SQLITE_OPEN_READ_ONLY`
    /// with `PRAGMA query_only = ON`), performing no schema migrations, file writes, or idempotency cleanup.
    pub fn open_read_only(db_path: impl AsRef<Path>) -> ErpResult<Self> {
        let path = db_path.as_ref().to_path_buf();
        validate_db_and_sidecars_no_symlink(&path)?;
        if !path.is_file() {
            return Err(ErpError::NotFound(format!(
                "workspace database not found at '{}'",
                path.display()
            )));
        }
        let open_ro = || -> ErpResult<Connection> {
            let conn = Connection::open_with_flags(
                &path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            configure_reader_pragmas(&conn)?;
            conn.execute_batch("PRAGMA query_only = ON;")?;
            Ok(conn)
        };
        let writer = open_ro()?;
        let readers = vec![open_ro()?, open_ro()?];
        Ok(Self {
            path: Some(path),
            writer: Mutex::new(writer),
            readers: ReaderPool::FileBacked {
                conns: Mutex::new(readers),
                available: Condvar::new(),
                size: 2,
            },
            upcasters: UpcasterRegistry::new(),
        })
    }

    /// Opens or creates a file-backed tenant SQLite WAL database with the default reader pool size (6).
    pub fn open(db_path: impl AsRef<Path>) -> ErpResult<Self> {
        Self::open_with_upcasters(db_path, DEFAULT_READER_POOL_SIZE, UpcasterRegistry::new())
    }

    /// Opens or creates a file-backed tenant SQLite WAL database with a custom reader pool size.
    pub fn open_with_pool_size(
        db_path: impl AsRef<Path>,
        reader_pool_size: usize,
    ) -> ErpResult<Self> {
        Self::open_with_upcasters(db_path, reader_pool_size, UpcasterRegistry::new())
    }

    /// Opens or creates a file-backed tenant SQLite WAL database with custom reader pool size and upcasters.
    pub fn open_with_upcasters(
        db_path: impl AsRef<Path>,
        reader_pool_size: usize,
        upcasters: UpcasterRegistry,
    ) -> ErpResult<Self> {
        let path = db_path.as_ref().to_path_buf();
        let pool_size = reader_pool_size.clamp(MIN_READER_POOL_SIZE, MAX_READER_POOL_SIZE);

        validate_db_and_sidecars_no_symlink(&path)?;

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
            set_private_dir_perms(parent)?;
        }

        let mut writer = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        configure_writer_pragmas(&writer)?;
        run_migrations(&mut writer)?;
        let _ = crate::http_idempotency::clear_stale_in_flight_http_idempotency(
            &writer,
            crate::http_idempotency::DEFAULT_IN_FLIGHT_LEASE_SECS,
        )?;
        harden_sqlite_files(&path)?;

        let mut readers = Vec::with_capacity(pool_size);
        for _ in 0..pool_size {
            let reader = Connection::open_with_flags(
                &path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            configure_reader_pragmas(&reader)?;
            readers.push(reader);
        }
        harden_sqlite_files(&path)?;

        Ok(Self {
            path: Some(path),
            writer: Mutex::new(writer),
            readers: ReaderPool::FileBacked {
                conns: Mutex::new(readers),
                available: Condvar::new(),
                size: pool_size,
            },
            upcasters,
        })
    }

    /// Opens an isolated in-memory SQLite database for fast tests (gracefully sharing one connection).
    pub fn open_in_memory() -> ErpResult<Self> {
        Self::open_in_memory_with_upcasters(UpcasterRegistry::new())
    }

    /// Opens an isolated in-memory SQLite database with custom event upcasters.
    pub fn open_in_memory_with_upcasters(upcasters: UpcasterRegistry) -> ErpResult<Self> {
        let mut writer = Connection::open_in_memory()?;
        writer.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
        writer.execute_batch("PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;")?;
        run_migrations(&mut writer)?;

        Ok(Self {
            path: None,
            writer: Mutex::new(writer),
            readers: ReaderPool::InMemoryShared,
            upcasters,
        })
    }

    /// Filesystem path of this database, or `None` if in-memory.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Configured number of pooled reader connections (returns `1` for in-memory DBs).
    pub fn reader_pool_size(&self) -> usize {
        match &self.readers {
            ReaderPool::FileBacked { size, .. } => *size,
            ReaderPool::InMemoryShared => 1,
        }
    }

    /// Checks out a read-only connection guard from the WAL reader pool.
    ///
    /// For file-backed databases this never touches the writer mutex.
    pub fn check_out_reader(&self) -> ErpResult<ReadConnGuard<'_>> {
        match &self.readers {
            ReaderPool::FileBacked {
                conns, available, ..
            } => {
                let mut pool = conns
                    .lock()
                    .map_err(|e| ErpError::Storage(format!("reader pool lock poisoned: {e}")))?;
                while pool.is_empty() {
                    pool = available
                        .wait(pool)
                        .map_err(|e| ErpError::Storage(format!("reader pool wait poisoned: {e}")))?;
                }
                let conn = pool
                    .pop()
                    .expect("non-empty reader pool guaranteed after wait loop");
                Ok(ReadConnGuard {
                    inner: ReadConnGuardInner::Pooled {
                        db: self,
                        conn: Some(conn),
                    },
                })
            }
            ReaderPool::InMemoryShared => {
                let guard = self
                    .writer
                    .lock()
                    .map_err(|e| ErpError::Storage(format!("writer lock poisoned: {e}")))?;
                Ok(ReadConnGuard {
                    inner: ReadConnGuardInner::InMemory(guard),
                })
            }
        }
    }

    /// Executes a read-only closure using a checked-out connection from the WAL reader pool.
    pub fn with_reader<T>(&self, f: impl FnOnce(&Connection) -> ErpResult<T>) -> ErpResult<T> {
        let guard = self.check_out_reader()?;
        f(&guard)
    }

    /// Executes a closure inside an atomic `BEGIN IMMEDIATE` writer transaction.
    ///
    /// Automatically commits on `Ok` and rolls back on `Err` or unwind.
    pub fn with_writer_tx<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> ErpResult<T>,
    ) -> ErpResult<T> {
        let mut conn = self
            .writer
            .lock()
            .map_err(|e| ErpError::Storage(format!("writer lock poisoned: {e}")))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Prepare from readers without holding the writer. Retry if any stock, master record
    /// or other input changed before the commit. The preparation must have no side effects.
    pub fn commit_from_snapshot<T, R, E: From<ErpError>>(
        &self,
        prepare: impl Fn() -> Result<T, E>,
        commit: impl Fn(&rusqlite::Transaction<'_>, T) -> ErpResult<R>,
    ) -> Result<R, E> {
        fn version(tx: &rusqlite::Transaction<'_>) -> ErpResult<(i64, i64, i64)> {
            // total_changes covers this writer, data_version covers every other connection.
            let external = tx.query_row("PRAGMA data_version", [], |r| r.get(0))?;
            Ok(tx.query_row(
                "SELECT total_changes(), COALESCE(MAX(seq), 0) FROM events",
                [],
                |r| Ok((external, r.get(0)?, r.get(1)?)),
            )?)
        }
        for attempt in 0..16 {
            if attempt > 0 {
                std::thread::yield_now();
            }
            let expected = self.with_writer_tx(version)?;
            let prepared = prepare();
            let result = self.with_writer_tx(|tx| {
                if version(tx)? != expected {
                    return Ok(None);
                }
                Ok(Some(match prepared {
                    Ok(data) => Ok(commit(tx, data)?),
                    Err(error) => Err(error),
                }))
            })?;
            if let Some(result) = result {
                return result;
            }
        }
        Err(ErpError::Validation(
            "The records changed. Review the latest details and try again.".into(),
        ).into())
    }

    /// Applies an extension schema migration to this tenant database if not yet recorded.
    pub fn apply_custom_migration(
        &self,
        version: u32,
        name: &str,
        sql: &str,
    ) -> ErpResult<bool> {
        let mut conn = self
            .writer
            .lock()
            .map_err(|e| ErpError::Storage(format!("writer lock poisoned: {e}")))?;
        apply_custom_migration(&mut conn, version, name, sql)
    }

    /// Writes a consistent, WAL-consolidated standalone SQLite snapshot to `dest` via `VACUUM INTO`.
    pub fn vacuum_into(&self, dest: &Path) -> ErpResult<()> {
        reject_symlink_path(dest, "vacuum destination")?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            reject_symlink_path(parent, "vacuum destination parent")?;
            fs::create_dir_all(parent)?;
            set_private_dir_perms(parent)?;
        }
        if dest.exists() {
            fs::remove_file(dest)?;
        }
        let conn = self
            .writer
            .lock()
            .map_err(|e| ErpError::Storage(format!("writer lock poisoned: {e}")))?;
        conn.execute(
            "VACUUM INTO ?1",
            params![dest.to_string_lossy().as_ref()],
        )?;
        set_private_file_perms(dest)?;
        Ok(())
    }

    /// Writes a consistent, standalone SQLite snapshot to `dest` via SQLite's online backup API
    /// from a WAL reader connection, guaranteeing a single point-in-time snapshot without
    /// blocking concurrent writers and supporting read-only and in-memory handles.
    pub fn snapshot_to(&self, dest: &Path) -> ErpResult<()> {
        reject_symlink_path(dest, "snapshot destination")?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            reject_symlink_path(parent, "snapshot destination parent")?;
            fs::create_dir_all(parent)?;
            set_private_dir_perms(parent)?;
        }
        if dest.exists() {
            fs::remove_file(dest)?;
        }
        self.with_reader(|src| {
            let mut dst = Connection::open_with_flags(
                dest,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            {
                let backup = rusqlite::backup::Backup::new(src, &mut dst)?;
                backup.run_to_completion(i32::MAX, Duration::from_millis(25), None)?;
            }
            // Clear any copied WAL header bit on page 1 so read-only readers can open without sidecars.
            let _: String = dst.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
            Ok(())
        })?;
        set_private_file_perms(dest)?;
        Ok(())
    }

    /// Updates static tenant metadata keys (`tenant_slug`, `business_profile`) in `proj_meta`.
    pub fn set_tenant_metadata(
        &self,
        tenant_slug: Option<&str>,
        business_profile: Option<&str>,
    ) -> ErpResult<()> {
        self.with_writer_tx(|tx| {
            if let Some(slug) = tenant_slug {
                tx.execute(
                    "INSERT INTO proj_meta (key, value) VALUES ('tenant_slug', ?1) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![slug],
                )?;
            }
            if let Some(profile) = business_profile {
                tx.execute(
                    "INSERT INTO proj_meta (key, value) VALUES ('business_profile', ?1) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![profile],
                )?;
            }
            Ok(())
        })
    }

    /// O(1) health statistics read exclusively from `proj_meta` (zero `events` table scans).
    pub fn health_stats(&self) -> ErpResult<TenantHealthStats> {
        let pool_size = self.reader_pool_size();
        let path_str = self.path.as_ref().map(|p| p.display().to_string());
        self.with_reader(|conn| read_health_stats(conn, pool_size, path_str))
    }

    /// O(1) list of known companies read from `proj_meta` / `proj_companies` (zero `events` scans).
    pub fn known_companies(&self) -> ErpResult<Vec<CompanyCode>> {
        self.with_reader(read_known_companies)
    }

    /// Recomputes and verifies the SHA-256 hash chain across every row in `events`.
    pub fn verify_event_hash_chain(&self) -> ErpResult<crate::event_chain::EventChainVerification> {
        self.with_reader(crate::event_chain::verify_event_hash_chain_on_conn)
    }

    /// Atomically allocates the next monotonic sequence number for `prefix_key` inside `BEGIN IMMEDIATE`.
    ///
    /// Starts at `1` on first allocation for each `prefix_key`.
    pub fn next_sequence(&self, prefix_key: &str) -> ErpResult<u64> {
        self.with_writer_tx(|tx| Self::next_sequence_in_tx(tx, prefix_key))
    }

    /// Allocates the next monotonic sequence number for `prefix_key` inside an active write
    /// transaction so sequence increments roll back cleanly with the surrounding mutation.
    pub fn next_sequence_in_tx(
        tx: &rusqlite::Transaction<'_>,
        prefix_key: &str,
    ) -> ErpResult<u64> {
        let key = prefix_key.trim();
        if key.is_empty() {
            return Err(ErpError::Validation(
                "sequence prefix_key must not be empty".into(),
            ));
        }
        let allocated: i64 = tx.query_row(
            "INSERT INTO proj_sequences (seq_key, next_val) VALUES (?1, 2) \
             ON CONFLICT(seq_key) DO UPDATE SET next_val = proj_sequences.next_val + 1 \
             RETURNING next_val - 1",
            params![key],
            |r| r.get(0),
        )?;
        Ok(allocated as u64)
    }

    /// Rebuilds every materialized `proj_*` table cleanly from the canonical `events` table inside
    /// a single `BEGIN IMMEDIATE` transaction (preserving `proj_sequences` and static tenant metadata).
    /// Returns the total number of events replayed.
    pub fn rebuild_projections(&self) -> ErpResult<u64> {
        self.with_writer_tx(|tx| rebuild_all_projections_in_tx(tx, &self.upcasters))
    }

    pub fn commit_close_in_tx(
        tx: &rusqlite::Transaction<'_>,
        event: EventEnvelope,
        cp: &Checkpoint,
    ) -> ErpResult<()> {
        let count: u64 = tx.query_row(
            "SELECT COUNT(*) FROM events WHERE company = ?1",
            [event.company.as_str()],
            |r| r.get(0),
        )?;
        cp.validate_close(&event, count)?;
        if Self::append_events_in_tx(tx, &[event])?.len() != 1 {
            return Err(ErpError::Storage("Could not save the period close.".into()));
        }
        Self::save_checkpoint_in_tx(tx, cp)
    }

    fn save_checkpoint_in_tx(tx: &rusqlite::Transaction<'_>, cp: &Checkpoint) -> ErpResult<()> {
        let state_json = serde_json::to_string(&cp.state_json)?;
        tx.execute(
            "INSERT OR REPLACE INTO checkpoints( \
                company, period_year, period_num, cutoff_event_id, cutoff_occurred_at, \
                event_count, state_hash, state_json, created_at \
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                cp.company.as_str(),
                cp.period.year,
                cp.period.period,
                cp.cutoff_event_id.to_string(),
                cp.cutoff_occurred_at.to_rfc3339(),
                cp.event_count as i64,
                cp.state_hash,
                state_json,
                cp.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Checks all stream versions before writing the events alongside other changes in this transaction.
    pub fn append_expected_in_tx(
        tx: &rusqlite::Transaction<'_>,
        expected: &[(&str, &str, u64)],
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        for &(kind, id, expected_version) in expected {
            let actual: u64 = tx.query_row(
                "SELECT COUNT(*) FROM events WHERE aggregate_type = ?1 AND aggregate_id = ?2",
                params![kind, id],
                |r| r.get::<_, i64>(0),
            )? as u64;
            if actual != expected_version {
                return Err(ErpError::ConcurrencyConflict {
                    aggregate: format!("{kind}:{id}"),
                    expected: expected_version,
                    actual,
                });
            }
        }

        Self::append_events_in_tx(tx, events)
    }

    /// Appends `events` to `events` and updates all materialized CQRS `proj_*` tables inside an
    /// active caller-owned writer transaction (idempotently skipping duplicate `event_id`s).
    /// Returns the newly inserted [`EventEnvelope`]s with their assigned `seq`.
    pub fn append_events_in_tx(
        tx: &rusqlite::Transaction<'_>,
        events: &[EventEnvelope],
    ) -> ErpResult<Vec<EventEnvelope>> {
        bomcad_erp_core::validate_store_events(events)?;
        let mut appended = Vec::with_capacity(events.len());
        for ev in events {
            if matches!(ev.event_type.as_str(), "journal.posted" | "journal.reversed")
                && let Some(period) = ev.payload.get("period")
                && let Ok(period) = serde_json::from_value::<FiscalPeriod>(period.clone())
            {
                let exists = tx
                    .prepare_cached("SELECT 1 FROM events WHERE event_id = ?1 LIMIT 1")?
                    .query_row(params![ev.id.to_string()], |_| Ok(()))
                    .optional()?
                    .is_some();
                if !exists {
                    let dup_je = tx
                        .prepare_cached(
                            "SELECT 1 FROM events \
                             WHERE company = ?1 AND aggregate_type = 'journal' \
                               AND aggregate_id = ?2 \
                               AND event_type IN ('journal.posted', 'journal.reversed') \
                             LIMIT 1",
                        )?
                        .query_row(params![ev.company.as_str(), &ev.aggregate_id], |_| Ok(()))
                        .optional()?
                        .is_some();
                    if dup_je {
                        return Err(ErpError::Validation(format!(
                            "duplicate journal entry id '{}' for company '{}'",
                            ev.aggregate_id, ev.company
                        )));
                    }
                    bomcad_erp_core::check_open_period_for_sqlite(tx, &ev.company, period)?;
                }
            }
            let Some(seq) = insert_event_row(tx, ev)? else {
                continue;
            };
            project_event_in_tx(tx, ev, seq)?;
            let mut ret = ev.clone();
            ret.seq = Some(seq);
            appended.push(ret);
        }
        crate::http_idempotency::bind_committed_events_in_tx(tx, &appended)?;
        Ok(appended)
    }

    /// Rebuilds all event-derived `proj_*` materialized tables inside an active caller-owned
    /// writer transaction (preserving `proj_sequences`, static tenant metadata, and companion CRUD
    /// tables such as `hana_baseline_master_snapshot` and `tenant_files`).
    pub fn rebuild_projections_in_tx(tx: &rusqlite::Transaction<'_>) -> ErpResult<()> {
        let upcasters = UpcasterRegistry::new();
        rebuild_all_projections_in_tx(tx, &upcasters)?;
        Ok(())
    }

    /// Same as [`TenantDb::rebuild_projections_in_tx`] with custom upcasters, returning the replay count.
    pub fn rebuild_projections_in_tx_with_upcasters(
        tx: &rusqlite::Transaction<'_>,
        upcasters: &UpcasterRegistry,
    ) -> ErpResult<u64> {
        rebuild_all_projections_in_tx(tx, upcasters)
    }

    /// Exports the entire canonical event log to a Git-traceable, deterministic JSONL file at `dest`.
    ///
    /// Uses a pooled reader connection (zero writer blocking) and atomically renames the written file.
    pub fn export_jsonl_audit_log(&self, dest: &Path) -> ErpResult<usize> {
        reject_symlink_path(dest, "JSONL export destination")?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            reject_symlink_path(parent, "JSONL export parent directory")?;
            if !parent.exists() {
                fs::create_dir_all(parent)?;
            }
            set_private_dir_perms(parent)?;
        }

        let parent_dir = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let tmp_name = format!(".jsonl-export-{}.tmp", uuid::Uuid::now_v7());
        let tmp_path = parent_dir.join(tmp_name);

        let write_res: ErpResult<usize> = self.with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
                 writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
                 git_commit, event_type, payload_json FROM events ORDER BY seq ASC",
            )?;
            let rows = stmt.query_map([], row_to_event)?;
            let file = File::create(&tmp_path)?;
            set_private_file_perms(&tmp_path)?;
            let mut writer = BufWriter::new(file);
            let mut count = 0usize;
            for row in rows {
                let mut ev = self.upcasters.upcast(row?)?;
                ev.seq = None;
                serde_json::to_writer(&mut writer, &ev)?;
                writer.write_all(b"\n")?;
                count += 1;
            }
            writer.flush()?;
            writer.get_ref().sync_all()?;
            Ok(count)
        });

        match write_res {
            Ok(count) => {
                fs::rename(&tmp_path, dest)?;
                set_private_file_perms(dest)?;
                Ok(count)
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp_path);
                Err(err)
            }
        }
    }

    /// Imports a Git-traceable JSONL audit log into this tenant database inside a single
    /// `BEGIN IMMEDIATE` transaction, deduplicating by `event_id` and updating all materialized
    /// CQRS projections atomically. Returns the count of newly imported events.
    pub fn import_jsonl_audit_log(&self, src: &Path) -> ErpResult<usize> {
        let meta = fs::symlink_metadata(src)?;
        if meta.file_type().is_symlink() {
            return Err(ErpError::Validation(format!(
                "symlink rejected for JSONL audit log import: '{}'",
                src.display()
            )));
        }
        if !meta.is_file() {
            return Err(ErpError::Validation(format!(
                "expected regular file for JSONL audit log import: '{}'",
                src.display()
            )));
        }

        let file = File::open(src)?;
        let reader = BufReader::new(file);
        let mut parsed = Vec::new();
        for (line_idx, line_res) in reader.lines().enumerate() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut ev: EventEnvelope = serde_json::from_str(trimmed).map_err(|e| {
                ErpError::Validation(format!(
                    "invalid JSONL event at '{}' line {}: {e}",
                    src.display(),
                    line_idx + 1
                ))
            })?;
            ev.seq = None;
            parsed.push(ev);
        }

        if parsed.is_empty() {
            return Ok(0);
        }

        let imported = self.with_writer_tx(|tx| {
            let mut inserted = 0usize;
            for ev in &parsed {
                let Some(seq) = insert_event_row(tx, ev)? else {
                    continue;
                };
                project_event_in_tx(tx, ev, seq)?;
                inserted += 1;
            }
            Ok(inserted)
        })?;

        if let Some(ref p) = self.path {
            let _ = harden_sqlite_files(p);
        }

        Ok(imported)
    }

    /// Convenience alias for [`EventStore::append`].
    pub fn append_batch(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        self.append(events)
    }

    /// Convenience alias for [`EventStore::get`].
    pub fn get_by_id(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        self.get(id)
    }

    // ---- O(1) Materialized Projection Queries ----

    pub fn company_projections(&self) -> ErpResult<Vec<CompanyProjectionRow>> {
        self.with_reader(read_company_projections)
    }

    pub fn query_gl_balances(
        &self,
        company: &CompanyCode,
        period: Option<&str>,
    ) -> ErpResult<Vec<GlBalanceRow>> {
        self.with_reader(|conn| read_gl_balances(conn, company.as_str(), period))
    }

    pub fn query_gl_entries(
        &self,
        company: &CompanyCode,
        period: Option<&str>,
        limit: Option<usize>,
    ) -> ErpResult<Vec<GlEntryRow>> {
        self.with_reader(|conn| read_gl_entries(conn, company.as_str(), period, limit))
    }

    pub fn query_stock_positions(
        &self,
        company: &CompanyCode,
        plant: Option<&str>,
        part_id: Option<&str>,
    ) -> ErpResult<Vec<StockPositionRow>> {
        self.with_reader(|conn| read_stock_positions(conn, company.as_str(), plant, part_id))
    }

    pub fn query_documents(
        &self,
        company: &CompanyCode,
        doc_kind: Option<&str>,
        status: Option<&str>,
    ) -> ErpResult<Vec<DocumentRow>> {
        self.with_reader(|conn| read_documents(conn, company.as_str(), doc_kind, status))
    }

    pub fn query_planned_orders(
        &self,
        company: &CompanyCode,
        plant: Option<&str>,
        part_id: Option<&str>,
    ) -> ErpResult<Vec<PlannedOrderRow>> {
        self.with_reader(|conn| read_planned_orders(conn, company.as_str(), plant, part_id))
    }

    pub fn query_bank_lines(
        &self,
        company: &CompanyCode,
        account_code: Option<&str>,
        status: Option<&str>,
    ) -> ErpResult<Vec<BankLineRow>> {
        self.with_reader(|conn| read_bank_lines(conn, company.as_str(), account_code, status))
    }

    pub fn query_pm_outages(
        &self,
        company: &CompanyCode,
        plant: Option<&str>,
        active_only: bool,
    ) -> ErpResult<Vec<PmOutageRow>> {
        self.with_reader(|conn| read_pm_outages(conn, company.as_str(), plant, active_only))
    }

    pub fn query_proposals(
        &self,
        company: &CompanyCode,
        status: Option<&str>,
    ) -> ErpResult<Vec<ProposalRow>> {
        self.with_reader(|conn| read_proposals(conn, company.as_str(), status))
    }

    // ---- V2 Indexed Execution Order Projections (PO, WO, SO, PR) ----

    pub fn query_purchase_orders(
        &self,
        company: &CompanyCode,
        status: Option<&str>,
    ) -> ErpResult<Vec<PurchaseOrderProjRow>> {
        self.with_reader(|conn| read_purchase_orders(conn, company.as_str(), status))
    }

    pub fn query_work_orders(
        &self,
        company: &CompanyCode,
        status: Option<&str>,
    ) -> ErpResult<Vec<WorkOrderProjRow>> {
        self.with_reader(|conn| read_work_orders(conn, company.as_str(), status))
    }

    pub fn query_sales_orders(
        &self,
        company: &CompanyCode,
        status: Option<&str>,
    ) -> ErpResult<Vec<SalesOrderProjRow>> {
        self.with_reader(|conn| read_sales_orders(conn, company.as_str(), status))
    }

    pub fn query_requisitions(
        &self,
        company: &CompanyCode,
        status: Option<&str>,
    ) -> ErpResult<Vec<RequisitionProjRow>> {
        self.with_reader(|conn| read_requisitions(conn, company.as_str(), status))
    }

    // ---- V2 Companion Tables (STO, ECO, MRP PIRs/Source Lists/Quotas/Triage, Files, Webhooks, HANA) ----

    pub fn upsert_sto(&self, row: &StoRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_sto_row(tx, row))
    }

    pub fn upsert_sto_in_tx(tx: &rusqlite::Transaction<'_>, row: &StoRow) -> ErpResult<()> {
        upsert_sto_row(tx, row)
    }

    pub fn get_sto(&self, sto_id: &str) -> ErpResult<Option<StoRow>> {
        self.with_reader(|conn| read_sto_by_id(conn, sto_id))
    }

    pub fn get_sto_in_tx(tx: &rusqlite::Transaction<'_>, sto_id: &str) -> ErpResult<Option<StoRow>> {
        read_sto_by_id(tx, sto_id)
    }

    pub fn list_stos(
        &self,
        company: &CompanyCode,
        receiving_plant: Option<&str>,
        status: Option<&str>,
    ) -> ErpResult<Vec<StoRow>> {
        self.with_reader(|conn| read_stos(conn, company.as_str(), receiving_plant, status))
    }

    pub fn upsert_eco(&self, row: &EcoRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_eco_row(tx, row))
    }

    pub fn upsert_eco_in_tx(tx: &rusqlite::Transaction<'_>, row: &EcoRow) -> ErpResult<()> {
        upsert_eco_row(tx, row)
    }

    pub fn get_eco(&self, eco_id: &str) -> ErpResult<Option<EcoRow>> {
        self.with_reader(|conn| read_eco_by_id(conn, eco_id))
    }

    pub fn list_ecos(
        &self,
        company: &CompanyCode,
        part_id: Option<&str>,
        status: Option<&str>,
    ) -> ErpResult<Vec<EcoRow>> {
        self.with_reader(|conn| read_ecos(conn, company.as_str(), part_id, status))
    }

    pub fn upsert_mrp_pir(&self, row: &MrpPirRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_mrp_pir_row(tx, row))
    }

    pub fn upsert_mrp_pir_in_tx(tx: &rusqlite::Transaction<'_>, row: &MrpPirRow) -> ErpResult<()> {
        upsert_mrp_pir_row(tx, row)
    }

    pub fn list_mrp_pirs(
        &self,
        company: &CompanyCode,
        plant: Option<&str>,
        part_id: Option<&str>,
    ) -> ErpResult<Vec<MrpPirRow>> {
        self.with_reader(|conn| read_mrp_pirs(conn, company.as_str(), plant, part_id))
    }

    pub fn delete_mrp_pir(&self, pir_id: &str) -> ErpResult<bool> {
        self.with_writer_tx(|tx| {
            let n = tx.execute("DELETE FROM mrp_pirs WHERE pir_id = ?1", params![pir_id])?;
            Ok(n > 0)
        })
    }

    pub fn upsert_mrp_source_list(&self, row: &MrpSourceListRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_mrp_source_list_row(tx, row))
    }

    pub fn upsert_mrp_source_list_in_tx(
        tx: &rusqlite::Transaction<'_>,
        row: &MrpSourceListRow,
    ) -> ErpResult<()> {
        upsert_mrp_source_list_row(tx, row)
    }

    pub fn list_mrp_source_lists(
        &self,
        company: &CompanyCode,
        plant: Option<&str>,
        part_id: Option<&str>,
    ) -> ErpResult<Vec<MrpSourceListRow>> {
        self.with_reader(|conn| read_mrp_source_lists(conn, company.as_str(), plant, part_id))
    }

    pub fn upsert_mrp_quota_arrangement(&self, row: &MrpQuotaArrangementRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_mrp_quota_row(tx, row))
    }

    pub fn upsert_mrp_quota_arrangement_in_tx(
        tx: &rusqlite::Transaction<'_>,
        row: &MrpQuotaArrangementRow,
    ) -> ErpResult<()> {
        upsert_mrp_quota_row(tx, row)
    }

    pub fn list_mrp_quota_arrangements(
        &self,
        company: &CompanyCode,
        plant: Option<&str>,
        part_id: Option<&str>,
    ) -> ErpResult<Vec<MrpQuotaArrangementRow>> {
        self.with_reader(|conn| read_mrp_quotas(conn, company.as_str(), plant, part_id))
    }

    pub fn upsert_mrp_exception_triage(&self, row: &MrpExceptionTriageRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_mrp_exception_triage_row(tx, row))
    }

    pub fn list_mrp_exception_triage(
        &self,
        company: &CompanyCode,
    ) -> ErpResult<Vec<MrpExceptionTriageRow>> {
        self.with_reader(|conn| read_mrp_exception_triage(conn, company.as_str()))
    }

    pub fn check_webhook_idempotency(
        &self,
        provider: &str,
        external_event_id: &str,
    ) -> ErpResult<Option<WebhookIdempotencyRow>> {
        self.with_reader(|conn| read_webhook_idempotency(conn, provider, external_event_id))
    }

    pub fn record_webhook_idempotency(&self, row: &WebhookIdempotencyRow) -> ErpResult<bool> {
        self.with_writer_tx(|tx| insert_webhook_idempotency(tx, row))
    }

    pub fn update_webhook_idempotency_status(
        &self,
        provider: &str,
        external_event_id: &str,
        status: &str,
        response_json: Option<&str>,
    ) -> ErpResult<()> {
        self.with_writer_tx(|tx| {
            update_webhook_idempotency(tx, provider, external_event_id, status, response_json)
        })
    }

    pub fn insert_tenant_file(&self, row: &TenantFileRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| insert_tenant_file_row(tx, row))
    }

    pub fn get_tenant_file(&self, file_id: &str) -> ErpResult<Option<TenantFileRow>> {
        self.with_reader(|conn| read_tenant_file_by_id(conn, file_id))
    }

    pub fn get_file(&self, file_id: &str) -> ErpResult<Option<TenantFileRow>> {
        self.get_tenant_file(file_id)
    }

    pub fn get_tenant_file_by_sha256(
        &self,
        company: &CompanyCode,
        sha256: &str,
    ) -> ErpResult<Option<TenantFileRow>> {
        self.with_reader(|conn| read_tenant_file_by_sha256(conn, company.as_str(), sha256))
    }

    pub fn list_tenant_files(
        &self,
        company: &CompanyCode,
        linked_entity_id: Option<&str>,
    ) -> ErpResult<Vec<TenantFileRow>> {
        self.with_reader(|conn| read_tenant_files(conn, company.as_str(), linked_entity_id))
    }

    pub fn list_files(
        &self,
        company: &CompanyCode,
        linked_entity_id: Option<&str>,
    ) -> ErpResult<Vec<TenantFileRow>> {
        self.list_tenant_files(company, linked_entity_id)
    }

    pub fn update_file_pdm_fields(
        &self,
        file_id: &str,
        update: &FilePdmFieldsUpdate,
    ) -> ErpResult<Option<TenantFileRow>> {
        self.with_writer_tx(|tx| update_tenant_file_pdm_fields(tx, file_id, update))
    }

    pub fn list_file_history(
        &self,
        company: &CompanyCode,
        file_id: &str,
    ) -> ErpResult<Vec<TenantFileRow>> {
        self.with_reader(|conn| read_tenant_file_history(conn, company.as_str(), file_id))
    }

    pub fn list_files_for_entity(
        &self,
        company: &CompanyCode,
        linked_entity_kind: Option<&str>,
        linked_entity_id: &str,
    ) -> ErpResult<Vec<TenantFileRow>> {
        self.with_reader(|conn| {
            read_tenant_files_for_entity(conn, company.as_str(), linked_entity_kind, linked_entity_id)
        })
    }

    // ---- V3 Companion Tables (ECO Workflows, Signoffs, Checklists, Comments, CAD Fit & Balloons) ----

    pub fn upsert_eco_workflow(&self, row: &EcoWorkflowRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_eco_workflow_row(tx, row))
    }

    pub fn get_eco_workflow(&self, workflow_id: &str) -> ErpResult<Option<EcoWorkflowRow>> {
        self.with_reader(|conn| read_eco_workflow_by_id(conn, workflow_id))
    }

    pub fn list_eco_workflows(
        &self,
        company: &CompanyCode,
        lane: Option<&str>,
    ) -> ErpResult<Vec<EcoWorkflowRow>> {
        self.with_reader(|conn| read_eco_workflows(conn, company.as_str(), lane))
    }

    pub fn delete_eco_workflow(&self, workflow_id: &str) -> ErpResult<bool> {
        self.with_writer_tx(|tx| delete_eco_workflow_row(tx, workflow_id))
    }

    pub fn insert_eco_signoff(&self, row: &EcoSignoffRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| insert_eco_signoff_row(tx, row))
    }

    pub fn list_eco_signoffs(
        &self,
        company: &CompanyCode,
        eco_id: &str,
    ) -> ErpResult<Vec<EcoSignoffRow>> {
        self.with_reader(|conn| read_eco_signoffs(conn, company.as_str(), eco_id))
    }

    pub fn upsert_eco_checklist_item(&self, row: &EcoChecklistItemRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_eco_checklist_item_row(tx, row))
    }

    pub fn list_eco_checklist_items(
        &self,
        company: &CompanyCode,
        eco_id: &str,
    ) -> ErpResult<Vec<EcoChecklistItemRow>> {
        self.with_reader(|conn| read_eco_checklist_items(conn, company.as_str(), eco_id))
    }

    pub fn delete_eco_checklist_item(&self, id: &str) -> ErpResult<bool> {
        self.with_writer_tx(|tx| delete_eco_checklist_item_row(tx, id))
    }

    pub fn insert_eco_comment(&self, row: &EcoCommentRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| insert_eco_comment_row(tx, row))
    }

    pub fn list_eco_comments(
        &self,
        company: &CompanyCode,
        eco_id: &str,
    ) -> ErpResult<Vec<EcoCommentRow>> {
        self.with_reader(|conn| read_eco_comments(conn, company.as_str(), eco_id))
    }

    pub fn upsert_cad_fit_rule(&self, row: &CadFitRuleRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_cad_fit_rule_row(tx, row))
    }

    pub fn list_cad_fit_rules(
        &self,
        company: &CompanyCode,
        part_id: Option<&str>,
    ) -> ErpResult<Vec<CadFitRuleRow>> {
        self.with_reader(|conn| read_cad_fit_rules(conn, company.as_str(), part_id))
    }

    pub fn delete_cad_fit_rule(&self, rule_id: &str) -> ErpResult<bool> {
        self.with_writer_tx(|tx| delete_cad_fit_rule_row(tx, rule_id))
    }

    pub fn insert_cad_fit_run(&self, row: &CadFitRunRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| insert_cad_fit_run_row(tx, row))
    }

    pub fn list_cad_fit_runs(
        &self,
        company: &CompanyCode,
        part_id: Option<&str>,
        file_id: Option<&str>,
    ) -> ErpResult<Vec<CadFitRunRow>> {
        self.with_reader(|conn| read_cad_fit_runs(conn, company.as_str(), part_id, file_id))
    }

    pub fn upsert_drawing_balloon(&self, row: &DrawingBalloonRow) -> ErpResult<()> {
        self.with_writer_tx(|tx| upsert_drawing_balloon_row(tx, row))
    }

    pub fn list_drawing_balloons(
        &self,
        company: &CompanyCode,
        file_id: &str,
    ) -> ErpResult<Vec<DrawingBalloonRow>> {
        self.with_reader(|conn| read_drawing_balloons(conn, company.as_str(), file_id))
    }

    pub fn delete_drawing_balloon(&self, id: &str) -> ErpResult<bool> {
        self.with_writer_tx(|tx| delete_drawing_balloon_row(tx, id))
    }

    pub fn save_hana_baseline_master_snapshot_in_tx(
        tx: &rusqlite::Transaction<'_>,
        sandbox_id: &str,
        rows: &[(&str, &str, &str)],
    ) -> ErpResult<usize> {
        save_hana_baseline_snapshot_rows(tx, sandbox_id, rows)
    }

    pub fn capture_hana_baseline_master_snapshot_in_tx(
        tx: &rusqlite::Transaction<'_>,
        sandbox_id: &str,
    ) -> ErpResult<usize> {
        capture_hana_baseline_master_snapshot(tx, sandbox_id)
    }

    pub fn load_hana_baseline_master_snapshot_in_tx(
        tx: &rusqlite::Transaction<'_>,
        sandbox_id: &str,
        table_name: Option<&str>,
    ) -> ErpResult<Vec<HanaBaselineSnapshotRow>> {
        read_hana_baseline_snapshot(tx, sandbox_id, table_name)
    }

    pub fn load_hana_baseline_master_snapshot(
        &self,
        sandbox_id: &str,
        table_name: Option<&str>,
    ) -> ErpResult<Vec<HanaBaselineSnapshotRow>> {
        self.with_reader(|conn| read_hana_baseline_snapshot(conn, sandbox_id, table_name))
    }

    pub fn restore_hana_baseline_master_snapshot_in_tx(
        tx: &rusqlite::Transaction<'_>,
        sandbox_id: &str,
    ) -> ErpResult<usize> {
        restore_hana_baseline_master_snapshot(tx, sandbox_id)
    }
}

impl EventStore for TenantDb {
    fn append(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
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
        self.with_writer_tx(|tx| Self::append_expected_in_tx(tx, expected, events))
    }

    fn query(&self, filter: &EventFilter) -> ErpResult<Vec<EventEnvelope>> {
        self.with_reader(|conn| {
            let mut sql = String::from(
                "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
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
            sql.push_str(" ORDER BY occurred_at ASC, event_id ASC, seq ASC");
            if let Some(lim) = filter.limit {
                sql.push_str(&format!(" LIMIT {lim}"));
            }

            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(vals), row_to_event)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(self.upcasters.upcast(r?)?);
            }
            Ok(out)
        })
    }

    fn get(&self, id: EventId) -> ErpResult<Option<EventEnvelope>> {
        self.with_reader(|conn| {
            let mut stmt = conn.prepare(
                "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, \
                 writer_id, aggregate_type, aggregate_id, correlation_id, causation_id, reverses, \
                 git_commit, event_type, payload_json FROM events WHERE event_id = ?1",
            )?;
            let mut rows = stmt.query_map(params![id.to_string()], row_to_event)?;
            match rows.next() {
                Some(r) => Ok(Some(self.upcasters.upcast(r?)?)),
                None => Ok(None),
            }
        })
    }

    fn latest_seq(&self) -> ErpResult<u64> {
        self.with_reader(|conn| {
            let meta_seq: Option<String> = conn
                .query_row(
                    "SELECT value FROM proj_meta WHERE key = 'last_seq'",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(s) = meta_seq
                && let Ok(val) = s.parse::<u64>()
            {
                return Ok(val);
            }
            let max: Option<i64> =
                conn.query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
            Ok(max.unwrap_or(0) as u64)
        })
    }

    fn save_checkpoint(&self, cp: &Checkpoint) -> ErpResult<()> {
        self.with_writer_tx(|tx| Self::save_checkpoint_in_tx(tx, cp))
    }

    fn commit_close(&self, event: EventEnvelope, cp: &Checkpoint) -> ErpResult<()> {
        self.with_writer_tx(|tx| Self::commit_close_in_tx(tx, event, cp))
    }

    fn latest_checkpoint(&self, company: &CompanyCode) -> ErpResult<Option<Checkpoint>> {
        self.with_reader(|conn| {
            let row: Option<(String, i32, u8, String, String, i64, String, String, String)> = conn
                .query_row(
                    "SELECT company, period_year, period_num, cutoff_event_id, cutoff_occurred_at, \
                     event_count, state_hash, state_json, created_at \
                     FROM checkpoints WHERE company = ?1 \
                     ORDER BY period_year DESC, period_num DESC LIMIT 1",
                    params![company.as_str()],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    },
                )
                .optional()?;

            let Some((co, yr, per, cid, cocc, cnt, hash, sjson, cat)) = row else {
                return Ok(None);
            };
            Ok(Some(Checkpoint {
                company: CompanyCode(co),
                period: FiscalPeriod::new(yr, per)?,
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
            }))
        })
    }
}

// ============================================================================
// Internal SQLite Configuration & Security Hygiene Helpers
// ============================================================================

fn configure_writer_pragmas(conn: &Connection) -> ErpResult<()> {
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16000;",
    )?;
    Ok(())
}

fn configure_reader_pragmas(conn: &Connection) -> ErpResult<()> {
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    conn.execute_batch(
        "PRAGMA query_only = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -8000;",
    )?;
    Ok(())
}

fn insert_event_row(tx: &Connection, ev: &EventEnvelope) -> ErpResult<Option<u64>> {
    let event_id_str = ev.id.to_string();
    let occurred_at_str = ev.occurred_at.to_rfc3339();
    let recorded_at_str = ev.recorded_at.to_rfc3339();
    let plant_str = ev.plant.as_ref().map(|p| p.as_str());
    let causation_str = ev.causation_id.map(|u| u.to_string());
    let reverses_str = ev.reverses.map(|u| u.to_string());
    let payload_json = serde_json::to_string(&ev.payload)?;
    let prev_hash = crate::event_chain::latest_event_hash_in_tx(tx)?;
    let changed = tx.execute(
        "INSERT OR IGNORE INTO events ( \
            event_id, schema_version, occurred_at, recorded_at, company, plant, actor_id, writer_id, \
            aggregate_type, aggregate_id, correlation_id, causation_id, reverses, git_commit, \
            event_type, payload_json, prev_hash, event_hash \
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, '')",
        params![
            event_id_str,
            ev.schema_version,
            occurred_at_str,
            recorded_at_str,
            ev.company.as_str(),
            plant_str,
            ev.actor_id,
            ev.writer_id,
            ev.aggregate_type,
            ev.aggregate_id,
            ev.correlation_id,
            causation_str,
            reverses_str,
            ev.git_commit,
            ev.event_type,
            payload_json,
            prev_hash,
        ],
    )?;
    if changed == 0 {
        return Ok(None);
    }
    let seq = tx.last_insert_rowid() as u64;
    let event_hash = crate::event_chain::compute_event_chain_hash(
        &prev_hash,
        &crate::event_chain::EventChainRow {
            seq,
            event_id: &event_id_str,
            schema_version: ev.schema_version,
            occurred_at: &occurred_at_str,
            recorded_at: &recorded_at_str,
            company: ev.company.as_str(),
            plant: plant_str,
            actor_id: &ev.actor_id,
            writer_id: &ev.writer_id,
            aggregate_type: &ev.aggregate_type,
            aggregate_id: &ev.aggregate_id,
            correlation_id: ev.correlation_id.as_deref(),
            causation_id: causation_str.as_deref(),
            reverses: reverses_str.as_deref(),
            git_commit: ev.git_commit.as_deref(),
            event_type: &ev.event_type,
            payload_json: &payload_json,
        },
    );
    tx.prepare_cached("UPDATE events SET event_hash = ?1 WHERE seq = ?2")?
        .execute(params![event_hash, seq as i64])?;
    Ok(Some(seq))
}

pub(crate) fn reject_symlink_path(path: &Path, label: &str) -> ErpResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ErpError::Validation(format!(
                    "symlink rejected for {label}: '{}'",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ErpError::Io(e)),
    }
}

pub(crate) fn sqlite_sidecar_paths(db_path: &Path) -> [PathBuf; 3] {
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let mut journal = db_path.as_os_str().to_os_string();
    journal.push("-journal");
    [PathBuf::from(wal), PathBuf::from(shm), PathBuf::from(journal)]
}

pub(crate) fn validate_db_and_sidecars_no_symlink(db_path: &Path) -> ErpResult<()> {
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let mut cur = Some(parent);
        while let Some(dir) = cur {
            if dir.as_os_str().is_empty() {
                break;
            }
            match fs::symlink_metadata(dir) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(ErpError::Validation(format!(
                            "symlink rejected for database parent directory: '{}'",
                            dir.display()
                        )));
                    }
                    if !meta.is_dir() {
                        return Err(ErpError::Validation(format!(
                            "database parent path is not a directory: '{}'",
                            dir.display()
                        )));
                    }
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    cur = dir.parent();
                }
                Err(e) => return Err(ErpError::Io(e)),
            }
        }
    }

    match fs::symlink_metadata(db_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(ErpError::Validation(format!(
                    "symlink rejected for SQLite database: '{}'",
                    db_path.display()
                )));
            }
            if !meta.is_file() {
                return Err(ErpError::Validation(format!(
                    "expected regular file for SQLite database: '{}'",
                    db_path.display()
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(ErpError::Io(e)),
    }

    for sidecar in sqlite_sidecar_paths(db_path) {
        match fs::symlink_metadata(&sidecar) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ErpError::Validation(format!(
                        "symlink rejected for SQLite sidecar: '{}'",
                        sidecar.display()
                    )));
                }
                if !meta.is_file() {
                    return Err(ErpError::Validation(format!(
                        "expected regular file for SQLite sidecar: '{}'",
                        sidecar.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(ErpError::Io(e)),
        }
    }

    Ok(())
}

pub(crate) fn harden_sqlite_files(db_path: &Path) -> ErpResult<()> {
    if db_path.exists() {
        set_private_file_perms(db_path)?;
    }
    for sidecar in sqlite_sidecar_paths(db_path) {
        if sidecar.exists() {
            set_private_file_perms(&sidecar)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn set_private_dir_perms(path: &Path) -> ErpResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn set_private_dir_perms(_path: &Path) -> ErpResult<()> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn set_private_file_perms(path: &Path) -> ErpResult<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn set_private_file_perms(_path: &Path) -> ErpResult<()> {
    Ok(())
}
