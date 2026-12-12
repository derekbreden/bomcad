use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use bomcad_erp_core::{
    ErpError, ErpResult, EventEnvelope, EventFilter, EventStore, JsonlSqliteStore, PartId,
    Revision, SqliteWalServerStore, Unit,
};
use bomcad_field::InstalledAsset;
use bomcad_procure::HsmReconciliationReport;
use bomcad_quality::{
    Characteristic, InspectionPlan, InspectionPlanId, InspectionStage, QualityEngine,
};
use bomcad_wire::ODataDataset;
use rust_decimal::Decimal;
use tokio::sync::broadcast;

use crate::phase2_state::{Phase2StateSnapshot, build_live_odata_dataset};
use crate::rbac::DefaultActorConfig;
use crate::workspace::{
    ComplianceRecord, ErpStateSnapshot, locate_web_erp_dir, locate_web_viewer_dir,
};

/// Active persistence mode of the workspace opened by `bomcad-server`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceMode {
    /// Tier 2–4 ACID multi-user server store (`<workspace>/server.sqlite`).
    ServerSqlite,
    /// Tier 1 solo Git JSONL + local SQLite WAL index (`<workspace>/ledger/events/`).
    Tier1Jsonl,
    /// Bare/local project folder (read-only safe; in-memory event store).
    BareReadOnly,
}

impl WorkspaceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServerSqlite => "server_sqlite",
            Self::Tier1Jsonl => "tier1_jsonl",
            Self::BareReadOnly => "bare_readonly",
        }
    }
}

/// Active event store wrapper supporting atomic Tier 1 -> Server SQLite graduation at runtime.
pub struct ActiveStore {
    pub mode: WorkspaceMode,
    pub store: Arc<dyn EventStore>,
    pub sqlite_store: Option<Arc<SqliteWalServerStore>>,
}

/// Configuration for opening a [`ServerState`].
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub workspace: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub default_actor: DefaultActorConfig,
    pub hsm_path_override: Option<PathBuf>,
}

impl ServerConfig {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            web_dir: None,
            default_actor: DefaultActorConfig::default(),
            hsm_path_override: None,
        }
    }

    pub fn with_web_dir(mut self, web_dir: Option<PathBuf>) -> Self {
        self.web_dir = web_dir;
        self
    }

    pub fn with_default_actor(mut self, actor: DefaultActorConfig) -> Self {
        self.default_actor = actor;
        self
    }

    pub fn with_hsm_path(mut self, hsm_path: Option<PathBuf>) -> Self {
        self.hsm_path_override = hsm_path;
        self
    }
}

/// Shared application state backing every Axum route and live SSE stream.
#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<ServerState>,
}

pub struct ServerState {
    pub workspace: PathBuf,
    pub web_erp_dir: Option<PathBuf>,
    pub web_viewer_dir: Option<PathBuf>,
    pub cpq_cache_dir: PathBuf,
    /// Kept alive for the server's lifetime when `cpq_cache_dir` or isolated HSM stores use tempdir.
    _temp_cache_guard: Option<tempfile::TempDir>,
    pub default_actor: DefaultActorConfig,
    pub hsm_path_override: Option<PathBuf>,
    pub active_store: RwLock<ActiveStore>,
    pub snapshot: ErpStateSnapshot,
    pub phase2_snapshot: Phase2StateSnapshot,
    pub odata_dataset: Arc<ODataDataset>,
    pub quality_engine: RwLock<QualityEngine>,
    pub field_assets: RwLock<Vec<InstalledAsset>>,
    pub compliance_records: RwLock<Vec<ComplianceRecord>>,
    pub hsm_cache: RwLock<Option<HsmReconciliationReport>>,
    pub sse_tx: broadcast::Sender<EventEnvelope>,
}

impl AppState {
    /// Opens an enterprise workspace (Tier 2–4 `server.sqlite` or Tier 1 `ledger/events/`) or
    /// starts cleanly against any bare/local project folder (including read-only `homesodamachine`).
    pub fn open(config: ServerConfig) -> Result<Self> {
        let workspace = config
            .workspace
            .canonicalize()
            .unwrap_or_else(|_| config.workspace.clone());

        let server_sqlite_path = workspace.join("server.sqlite");
        let tier1_events_dir = workspace.join("ledger").join("events");
        let is_hsm_checkout = workspace.join("hardware/ledger/materials.json").is_file();

        let active_store = if server_sqlite_path.is_file() {
            let s = Arc::new(
                SqliteWalServerStore::open(&server_sqlite_path)
                    .with_context(|| format!("opening {}", server_sqlite_path.display()))?,
            );
            ActiveStore {
                mode: WorkspaceMode::ServerSqlite,
                store: s.clone(),
                sqlite_store: Some(s),
            }
        } else if tier1_events_dir.is_dir() && !is_hsm_checkout {
            let s = Arc::new(
                JsonlSqliteStore::open(&workspace)
                    .with_context(|| format!("opening Tier 1 JSONL store at {}", workspace.display()))?,
            );
            ActiveStore {
                mode: WorkspaceMode::Tier1Jsonl,
                store: s,
                sqlite_store: None,
            }
        } else {
            let s = Arc::new(
                SqliteWalServerStore::open_in_memory()
                    .context("opening in-memory read-only server store")?,
            );
            ActiveStore {
                mode: WorkspaceMode::BareReadOnly,
                store: s.clone(),
                sqlite_store: Some(s),
            }
        };

        let snapshot = ErpStateSnapshot::load_from_workspace(&workspace)?;
        let phase2_snapshot = Phase2StateSnapshot::load_from_workspace(&workspace)?;
        let odata_dataset = build_live_odata_dataset(&workspace, &snapshot, &*active_store.store);
        let quality_engine = hydrate_quality_engine(&*active_store.store, &snapshot);
        let web_erp_dir = locate_web_erp_dir(config.web_dir.as_deref(), &workspace);
        let web_viewer_dir = locate_web_viewer_dir(web_erp_dir.as_deref(), &workspace);

        // Keep read-only / homesodamachine workspaces completely untouched by using a TempDir
        // for dynamically generated CPQ `.mesh` files unless this is a dedicated ERP workspace.
        let use_workspace_cache =
            !is_hsm_checkout && active_store.mode != WorkspaceMode::BareReadOnly;
        let (cpq_cache_dir, temp_guard) = if use_workspace_cache {
            let dir = workspace.join(".bomcad").join("cpq-cache");
            fs::create_dir_all(&dir)
                .with_context(|| format!("creating CPQ cache dir {}", dir.display()))?;
            (dir, None)
        } else {
            let td = tempfile::tempdir().context("creating temporary CPQ cache dir")?;
            let dir = td.path().join("cpq-cache");
            fs::create_dir_all(&dir)?;
            (dir, Some(td))
        };

        let field_assets = snapshot.field_assets.clone();
        let compliance_records = snapshot.compliance_records.clone();
        let (sse_tx, _) = broadcast::channel(512);

        Ok(Self {
            inner: Arc::new(ServerState {
                workspace,
                web_erp_dir,
                web_viewer_dir,
                cpq_cache_dir,
                _temp_cache_guard: temp_guard,
                default_actor: config.default_actor,
                hsm_path_override: config.hsm_path_override,
                active_store: RwLock::new(active_store),
                snapshot,
                phase2_snapshot,
                odata_dataset,
                quality_engine: RwLock::new(quality_engine),
                field_assets: RwLock::new(field_assets),
                compliance_records: RwLock::new(compliance_records),
                hsm_cache: RwLock::new(None),
                sse_tx,
            }),
        })
    }

    pub fn store(&self) -> Arc<dyn EventStore> {
        self.inner
            .active_store
            .read()
            .expect("active_store read lock")
            .store
            .clone()
    }

    pub fn mode(&self) -> WorkspaceMode {
        self.inner
            .active_store
            .read()
            .expect("active_store read lock")
            .mode
    }

    /// Appends domain events to the active [`EventStore`] and broadcasts every appended
    /// [`EventEnvelope`] to all live `/api/stream` SSE subscribers.
    pub fn append_and_broadcast(&self, events: &[EventEnvelope]) -> ErpResult<Vec<EventEnvelope>> {
        let store = self.store();
        let appended = store.append(events)?;
        for ev in &appended {
            let _ = self.inner.sse_tx.send(ev.clone());
        }
        Ok(appended)
    }

    /// Broadcasts an already-appended [`EventEnvelope`] to all live `/api/stream` SSE subscribers.
    pub fn broadcast_event(&self, ev: EventEnvelope) {
        let _ = self.inner.sse_tx.send(ev);
    }

    /// Queries every newly persisted [`EventEnvelope`] with `seq > since_seq` and broadcasts them
    /// live to all `/api/stream` SSE subscribers.
    pub fn broadcast_events_since(&self, since_seq: u64) -> Vec<EventEnvelope> {
        let store = self.store();
        let new_events = store
            .query(&EventFilter {
                since_seq: Some(since_seq),
                ..Default::default()
            })
            .unwrap_or_default();
        for ev in &new_events {
            let _ = self.inner.sse_tx.send(ev.clone());
        }
        new_events
    }

    /// Executes one-way solo Tier 1 (`JsonlSqliteStore`) -> server (`SqliteWalServerStore`)
    /// event replay graduation and broadcasts newly replayed events over SSE.
    pub fn graduate_tier1_to_server(
        &self,
        source_dir: Option<&Path>,
        target_sqlite: Option<&Path>,
    ) -> ErpResult<GraduationOutcome> {
        let src_path = source_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.inner.workspace.clone());
        let events_dir = src_path.join("ledger").join("events");
        if !events_dir.is_dir() {
            return Err(ErpError::NotFound(format!(
                "no Tier 1 JSONL ledger found at {}",
                events_dir.display()
            )));
        }

        let jsonl = JsonlSqliteStore::open(&src_path)?;
        let snapshot_events = jsonl.export_snapshot()?;

        let (target_path_str, graduated_count, total_server_events, new_mode) =
            if let Some(custom_target) = target_sqlite {
                let server = SqliteWalServerStore::open(custom_target)?;
                let n = server.graduate_from_jsonl(&jsonl)?;
                let total = server.latest_seq()?;
                (
                    custom_target.display().to_string(),
                    n,
                    total,
                    self.mode(),
                )
            } else {
                let mut guard = self
                    .inner
                    .active_store
                    .write()
                    .map_err(|e| ErpError::Storage(e.to_string()))?;

                match guard.mode {
                    WorkspaceMode::ServerSqlite => {
                        let sqlite = guard
                            .sqlite_store
                            .clone()
                            .ok_or_else(|| ErpError::Storage("missing sqlite server store".into()))?;
                        let n = sqlite.graduate_from_jsonl(&jsonl)?;
                        let total = sqlite.latest_seq()?;
                        (
                            self.inner.workspace.join("server.sqlite").display().to_string(),
                            n,
                            total,
                            WorkspaceMode::ServerSqlite,
                        )
                    }
                    WorkspaceMode::Tier1Jsonl => {
                        let db_path = self.inner.workspace.join("server.sqlite");
                        let server = Arc::new(SqliteWalServerStore::open(&db_path)?);
                        let n = server.graduate_from_jsonl(&jsonl)?;
                        let total = server.latest_seq()?;
                        guard.mode = WorkspaceMode::ServerSqlite;
                        guard.store = server.clone();
                        guard.sqlite_store = Some(server);
                        (
                            db_path.display().to_string(),
                            n,
                            total,
                            WorkspaceMode::ServerSqlite,
                        )
                    }
                    WorkspaceMode::BareReadOnly => {
                        let sqlite = guard
                            .sqlite_store
                            .clone()
                            .ok_or_else(|| ErpError::Storage("missing sqlite store".into()))?;
                        let n = sqlite.graduate_from_jsonl(&jsonl)?;
                        let total = sqlite.latest_seq()?;
                        (
                            ":memory:".to_string(),
                            n,
                            total,
                            WorkspaceMode::BareReadOnly,
                        )
                    }
                }
            };

        // Broadcast graduated events (up to last 32 to avoid overflowing the broadcast ring on huge logs)
        // or the tail so live SSE observers see graduation immediately.
        let tail_start = snapshot_events.len().saturating_sub(32);
        for ev in &snapshot_events[tail_start..] {
            let _ = self.inner.sse_tx.send(ev.clone());
        }

        Ok(GraduationOutcome {
            graduated_events: graduated_count,
            source_events_total: snapshot_events.len(),
            total_server_events,
            source_dir: src_path.display().to_string(),
            target_sqlite: target_path_str,
            mode: new_mode.as_str().to_string(),
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GraduationOutcome {
    pub graduated_events: usize,
    pub source_events_total: usize,
    pub total_server_events: u64,
    pub source_dir: String,
    pub target_sqlite: String,
    pub mode: String,
}

fn dec_lit(s: &str) -> Decimal {
    s.parse::<Decimal>().expect("valid decimal literal")
}

/// Replays `qm.*` events from `store` and registers default in-process MES inspection plans for
/// workspace work-order parts so live shop-floor QA tolerance checks work out of the box.
fn hydrate_quality_engine(store: &dyn EventStore, snapshot: &ErpStateSnapshot) -> QualityEngine {
    let mut qe = QualityEngine::new("bomcad-server-qm");
    let _ = qe.replay_from_store(store, None);

    let mut parts_seen: std::collections::BTreeSet<(PartId, Revision)> =
        std::collections::BTreeSet::new();
    for wo in &snapshot.work_orders {
        parts_seen.insert((wo.part_id.clone(), wo.revision.clone()));
    }
    if parts_seen.is_empty() {
        parts_seen.insert((PartId::new("VT-MCR-600-ATEX"), Revision::new("A")));
    }

    for (part_id, rev) in parts_seen {
        let plan_id = InspectionPlanId::new(format!("QP-MES-{}", part_id));
        if qe.plan(&plan_id).is_some() {
            continue;
        }
        let mut ch_gap = Characteristic::bilateral(
            "CH-MOTOR-GAP",
            "Motor-to-Drum Radial Clearance (mm)",
            dec_lit("15.00"),
            dec_lit("-12.00"),
            dec_lit("85.00"),
            Unit::Mm,
        );
        ch_gap.critical = true;

        let mut ch_clearance = Characteristic::bilateral(
            "CH-CLEARANCE-MM",
            "3D Assembly Mating Clearance (mm)",
            dec_lit("3.00"),
            dec_lit("-1.00"),
            dec_lit("5.00"),
            Unit::Mm,
        );
        ch_clearance.critical = true;

        let mut ch_torque = Characteristic::bilateral(
            "CH-FLANGE-TORQUE",
            "Flange Mounting Bolt Torque (Nm)",
            dec_lit("48.0"),
            dec_lit("-3.0"),
            dec_lit("3.0"),
            Unit::Ea,
        );
        ch_torque.critical = true;

        let mut ch_hipot = Characteristic::bilateral(
            "CH-HIPOT-V",
            "ATEX Dielectric Hi-Pot Withstand Voltage (V)",
            dec_lit("2500.0"),
            dec_lit("-50.0"),
            dec_lit("100.0"),
            Unit::Volt,
        );
        ch_hipot.critical = true;

        let mut ch_bore = Characteristic::bilateral(
            "CH-BORE-DIA",
            "Precision Bearing Bore Diameter (mm)",
            dec_lit("50.00"),
            dec_lit("-0.05"),
            dec_lit("0.05"),
            Unit::Mm,
        );
        ch_bore.critical = true;

        let _ = qe.register_plan(InspectionPlan {
            id: plan_id,
            part_id,
            revision: rev,
            stage: InspectionStage::InProcess,
            title: "In-Process Shop-Floor 3D MES QA Plan".into(),
            characteristics: vec![ch_gap, ch_clearance, ch_torque, ch_hipot, ch_bore],
            required_digital_checks: Vec::new(),
            atex_certificate_ref: Some("TUV-ATEX-2026-VT600-01".into()),
        });
    }

    qe
}
