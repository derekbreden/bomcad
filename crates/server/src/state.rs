use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use bomcad_erp_core::{
    Actor, CompanyCode, ErpError, ErpResult, EventEnvelope, EventFilter, EventStore,
    JsonlSqliteStore, LotId, PartId, PlantId, Revision, SerialNo, SqliteWalServerStore, Unit,
};
use bomcad_field::{AsBuiltComponent, InstalledAsset, ServiceRecord};
use bomcad_procure::HsmReconciliationReport;
use bomcad_quality::{
    Characteristic, InspectionPlan, InspectionPlanId, InspectionStage, QualityEngine,
};
use bomcad_wire::ODataDataset;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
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
    pub v2_port: u16,
    pub v2_auth_mode: Option<bomcad_auth::AuthMode>,
}

impl ServerConfig {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            workspace: workspace.into(),
            web_dir: None,
            default_actor: DefaultActorConfig::default(),
            hsm_path_override: None,
            v2_port: crate::v2::DEFAULT_V2_PORT,
            v2_auth_mode: None,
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

    pub fn with_v2_port(mut self, port: u16) -> Self {
        self.v2_port = port;
        self
    }

    pub fn with_v2_auth_mode(mut self, mode: Option<bomcad_auth::AuthMode>) -> Self {
        self.v2_auth_mode = mode;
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
    pub serve_assets: bool,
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
    /// Serializes Phase 3 validate -> append critical sections to prevent TOCTOU races.
    pub write_lock: tokio::sync::Mutex<()>,
    /// Persistent fail-closed Wave 1 `/api/v2/*` platform control plane state.
    pub v2: Arc<crate::v2::V2State>,
}

impl AppState {
    /// Opens an enterprise workspace (Tier 2–4 `server.sqlite` or Tier 1 `ledger/events/`) or
    /// starts cleanly against any bare/local project folder (including read-only `homesodamachine`).
    pub fn open(config: ServerConfig) -> Result<Self> {
        Self::open_with_assets(config, true)
    }

    /// In-process clients supply their own signed UI. Never serve project-local scripts or
    /// create a workspace cache for them.
    pub fn open_embedded(config: ServerConfig) -> Result<Self> {
        Self::open_with_assets(config, false)
    }

    fn open_with_assets(config: ServerConfig, serve_assets: bool) -> Result<Self> {
        #[cfg(target_os = "macos")]
        if let Some(jsc) = bomcad_io::JscStepConverter::discover() {
            let step_cache = bomcad_io::default_step_cache_dir();
            let _ = bomcad_io::set_step_converter_if_unset(Arc::new(jsc), Some(&step_cache));
        }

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
        let (web_erp_dir, web_viewer_dir) = if serve_assets {
            let erp = locate_web_erp_dir(config.web_dir.as_deref(), &workspace);
            let viewer = locate_web_viewer_dir(erp.as_deref(), &workspace);
            (erp, viewer)
        } else {
            (None, None)
        };

        // Keep read-only / homesodamachine workspaces completely untouched by using a TempDir
        // for dynamically generated CPQ `.mesh` files unless this is a dedicated ERP workspace.
        let use_workspace_cache =
            serve_assets && !is_hsm_checkout && active_store.mode != WorkspaceMode::BareReadOnly;
        let (cpq_cache_dir, temp_guard) = if use_workspace_cache {
            let dot_bomcad = workspace.join(".bomcad");
            match fs::symlink_metadata(&dot_bomcad) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        anyhow::bail!(
                            "refusing symlinked or non-directory workspace cache parent {}",
                            dot_bomcad.display()
                        );
                    }
                    let canon_dot = fs::canonicalize(&dot_bomcad).with_context(|| {
                        format!("canonicalizing workspace .bomcad dir {}", dot_bomcad.display())
                    })?;
                    if !canon_dot.starts_with(&workspace) {
                        anyhow::bail!(
                            "workspace .bomcad dir {} escapes workspace boundary",
                            dot_bomcad.display()
                        );
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&dot_bomcad)
                        .with_context(|| format!("creating {}", dot_bomcad.display()))?;
                }
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("inspecting {}", dot_bomcad.display()));
                }
            }

            let dir = dot_bomcad.join("cpq-cache");
            match fs::symlink_metadata(&dir) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        anyhow::bail!(
                            "refusing symlinked or non-directory CPQ cache dir {}",
                            dir.display()
                        );
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&dir)
                        .with_context(|| format!("creating CPQ cache dir {}", dir.display()))?;
                }
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("inspecting CPQ cache dir {}", dir.display()));
                }
            }
            let verified_dir = verify_confined_real_dir(&dir, &workspace).ok_or_else(|| {
                anyhow::anyhow!(
                    "CPQ cache dir {} is symlinked or escapes workspace boundary",
                    dir.display()
                )
            })?;
            (verified_dir, None)
        } else {
            let td = tempfile::tempdir().context("creating temporary CPQ cache dir")?;
            let canon_root =
                fs::canonicalize(td.path()).unwrap_or_else(|_| td.path().to_path_buf());
            let dir = canon_root.join("cpq-cache");
            fs::create_dir_all(&dir)?;
            let verified_dir = verify_confined_real_dir(&dir, &canon_root).unwrap_or(dir);
            (verified_dir, Some(td))
        };

        let v2_root = resolve_durable_v2_root(
            &workspace,
            serve_assets,
            is_hsm_checkout,
            server_sqlite_path.is_file(),
            tier1_events_dir.is_dir(),
        )?;
        let v2 = Arc::new(
            crate::v2::V2State::open(&v2_root, config.v2_auth_mode.clone(), config.v2_port)
                .with_context(|| {
                    format!(
                        "initializing durable v2 platform state under {}",
                        v2_root.display()
                    )
                })?
                .with_workspace_root(&workspace),
        );

        let field_assets = hydrate_field_assets(&*active_store.store, &snapshot);
        let compliance_records = snapshot.compliance_records.clone();
        let (sse_tx, _) = broadcast::channel(512);

        let app = Self {
            inner: Arc::new(ServerState {
                workspace,
                serve_assets,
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
                write_lock: tokio::sync::Mutex::new(()),
                v2,
            }),
        };
        if serve_assets || app.mode() != WorkspaceMode::BareReadOnly {
            app.preserve_private_permissions();
        }
        Ok(app)
    }

    /// Preserves owner-only Unix permissions (clearing `0o077` bits without widening read-only
    /// owner modes) whenever the workspace directory, `server.sqlite`, or confined
    /// `.bomcad/ledger.sqlite` is restricted to owner-only access (`mode & 0o077 == 0`).
    /// Never follows symlinks and never alters public/shared modes.
    pub fn preserve_private_permissions(&self) {
        preserve_private_permissions_at(&self.inner.workspace, None);
    }

    /// Returns an RAII guard whose `Drop` enforces [`Self::preserve_private_permissions`] even on
    /// early `?` error returns after partial SQLite/WAL/JSONL writes.
    pub(crate) fn private_perm_guard(&self) -> PrivatePermGuard<'_> {
        PrivatePermGuard::new(self)
    }

    /// Returns `true` when `actor` either has no plant restriction (`allowed_plants.is_empty()`)
    /// or covers every known plant belonging to `company`.
    pub(crate) fn has_company_wide_plant_scope(
        &self,
        actor: &Actor,
        company: &CompanyCode,
    ) -> bool {
        if actor.allowed_plants.is_empty() {
            return true;
        }
        let company_plants = self.known_plants_for_company(company);
        !company_plants.is_empty()
            && company_plants
                .iter()
                .all(|p| actor.allowed_plants.iter().any(|ap| ap == p))
    }

    /// Verifies `cpq_cache_dir` (and its `.bomcad` parent when workspace-backed) is a real,
    /// non-symlinked directory confined to its allowed root.
    pub(crate) fn verify_cpq_cache_dir(&self) -> CpqCacheDirStatus {
        if let Some(ref td) = self.inner._temp_cache_guard {
            let canon_root = fs::canonicalize(td.path()).unwrap_or_else(|_| td.path().to_path_buf());
            return match verify_confined_real_dir(&self.inner.cpq_cache_dir, &canon_root) {
                Some(p) => CpqCacheDirStatus::Valid(p),
                None if fs::symlink_metadata(&self.inner.cpq_cache_dir).is_ok() => {
                    CpqCacheDirStatus::SymlinkRejected
                }
                None => CpqCacheDirStatus::Missing,
            };
        }
        let canon_ws = fs::canonicalize(&self.inner.workspace)
            .unwrap_or_else(|_| self.inner.workspace.clone());
        let dot_bomcad = canon_ws.join(".bomcad");
        let cpq_dir = dot_bomcad.join("cpq-cache");
        if let Some(p) = verify_confined_real_dir(&cpq_dir, &canon_ws) {
            CpqCacheDirStatus::Valid(p)
        } else if fs::symlink_metadata(&dot_bomcad).is_ok()
            || fs::symlink_metadata(&cpq_dir).is_ok()
            || fs::symlink_metadata(&self.inner.cpq_cache_dir).is_ok()
        {
            CpqCacheDirStatus::SymlinkRejected
        } else {
            CpqCacheDirStatus::Missing
        }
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
        self.preserve_private_permissions();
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

    /// Resolves the owning [`CompanyCode`] for `plant` across master profiles, Phase 2 snapshots,
    /// and the live [`EventStore`].
    pub fn company_for_plant(&self, plant: &PlantId) -> Option<CompanyCode> {
        let store = self.store();
        if let Some(co) = self
            .inner
            .snapshot
            .company_for_plant_with_store(plant, &*store)
        {
            return Some(co);
        }
        if let Some(eq) = self
            .inner
            .phase2_snapshot
            .maintenance
            .equipment
            .iter()
            .find(|e| &e.plant == plant)
        {
            return Some(eq.company.clone());
        }
        if let Some(st) = self
            .inner
            .phase2_snapshot
            .mes
            .stations
            .iter()
            .find(|s| &s.plant == plant)
        {
            return Some(st.company.clone());
        }
        None
    }

    /// Resolves the owning [`CompanyCode`] for `plant` from concrete workspace definitions
    /// (master profiles, operational docs, persisted events, PM equipment, MES stations).
    /// Only falls back to country-prefix matching via [`Self::company_for_plant`] when no
    /// explicit plant profiles exist in the workspace snapshot, so forged plant headers like
    /// `X-Bomcad-Plants: DE-FAKE` cannot mint company access via prefix guessing.
    pub fn resolve_actor_plant_company(&self, plant: &PlantId) -> Option<CompanyCode> {
        let store = self.store();
        if let Some(co) = self.inner.snapshot.company_for_plant(plant) {
            return Some(co);
        }
        if let Ok(events) = store.query(&EventFilter {
            plant: Some(plant.clone()),
            limit: Some(1),
            ..Default::default()
        }) {
            if let Some(ev) = events.first() {
                return Some(ev.company.clone());
            }
        }
        if let Some(eq) = self
            .inner
            .phase2_snapshot
            .maintenance
            .equipment
            .iter()
            .find(|e| &e.plant == plant)
        {
            return Some(eq.company.clone());
        }
        if let Some(st) = self
            .inner
            .phase2_snapshot
            .mes
            .stations
            .iter()
            .find(|s| &s.plant == plant)
        {
            return Some(st.company.clone());
        }
        if self.inner.snapshot.plants.is_empty() {
            return self.company_for_plant(plant);
        }
        None
    }

    /// Collects all known [`PlantId`]s belonging to `company` across master profiles,
    /// operational documents, Phase 2 snapshots, and persisted events.
    pub fn known_plants_for_company(&self, company: &CompanyCode) -> BTreeSet<PlantId> {
        let mut plants = BTreeSet::new();
        let snap = &self.inner.snapshot;
        for p in &snap.plants {
            if &p.company == company {
                plants.insert(p.id.clone());
            }
        }
        for lane in &snap.transfer_lanes {
            if &lane.from_company == company {
                plants.insert(lane.from_plant.clone());
            }
            if &lane.to_company == company {
                plants.insert(lane.to_plant.clone());
            }
        }
        for wo in &snap.work_orders {
            if &wo.company == company {
                plants.insert(wo.plant.clone());
            }
        }
        for po in &snap.purchase_orders {
            if &po.company == company {
                plants.insert(po.plant.clone());
            }
        }
        for so in &snap.sales_orders {
            if &so.company == company {
                plants.insert(so.plant.clone());
            }
        }
        for asset in &snap.field_assets {
            if &asset.company == company {
                plants.insert(asset.plant.clone());
            }
        }
        for eq in &self.inner.phase2_snapshot.maintenance.equipment {
            if &eq.company == company {
                plants.insert(eq.plant.clone());
            }
        }
        for st in &self.inner.phase2_snapshot.mes.stations {
            if &st.company == company {
                plants.insert(st.plant.clone());
            }
        }
        if let Ok(events) = self.store().query(&EventFilter {
            company: Some(company.clone()),
            ..Default::default()
        }) {
            for ev in events {
                if let Some(pl) = ev.plant {
                    plants.insert(pl);
                }
            }
        }
        plants
    }

    /// Executes one-way solo Tier 1 (`JsonlSqliteStore`) -> server (`SqliteWalServerStore`)
    /// event replay graduation and broadcasts newly replayed events over SSE.
    ///
    /// Both `source_dir` and `target_sqlite` are strictly confined inside `self.inner.workspace`
    /// via canonicalized containment checks (rejecting `..`, paths outside workspace, and symlinks).
    pub fn graduate_tier1_to_server(
        &self,
        source_dir: Option<&Path>,
        target_sqlite: Option<&Path>,
    ) -> ErpResult<GraduationOutcome> {
        let canon_ws = fs::canonicalize(&self.inner.workspace)
            .unwrap_or_else(|_| self.inner.workspace.clone());

        let src_path = match source_dir {
            Some(p) => confine_workspace_path(&canon_ws, p, true, "source_dir")?,
            None => canon_ws.clone(),
        };

        let confined_target = match target_sqlite {
            Some(p) => {
                let resolved = confine_workspace_path(&canon_ws, p, false, "target_sqlite")?;
                let ext_ok = resolved
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("sqlite") || e.eq_ignore_ascii_case("db")
                    });
                if !ext_ok {
                    return Err(ErpError::Validation(
                        "target_sqlite must end with .sqlite or .db".into(),
                    ));
                }
                Some(resolved)
            }
            None => None,
        };

        let _perm_guard = PrivatePermGuard::with_extra_sqlite(self, confined_target.clone());

        let ledger_dir = src_path.join("ledger");
        let events_dir = ledger_dir.join("events");
        let ledger_is_symlink = fs::symlink_metadata(&ledger_dir)
            .ok()
            .is_some_and(|m| m.file_type().is_symlink());
        let events_is_symlink = fs::symlink_metadata(&events_dir)
            .ok()
            .is_some_and(|m| m.file_type().is_symlink());
        if ledger_is_symlink || events_is_symlink {
            return Err(ErpError::Validation(
                "source_dir ledger/events must not be symlinked".into(),
            ));
        }
        if !events_dir.is_dir() {
            return Err(ErpError::NotFound(format!(
                "no Tier 1 JSONL ledger found at {}",
                events_dir.display()
            )));
        }
        let canon_events = verify_confined_real_dir(&events_dir, &canon_ws).ok_or_else(|| {
            ErpError::Validation(
                "source_dir ledger/events is symlinked or escapes workspace boundary".into(),
            )
        })?;
        if let Ok(entries) = fs::read_dir(&canon_events) {
            for entry in entries.flatten() {
                if fs::symlink_metadata(entry.path())
                    .ok()
                    .is_some_and(|m| m.file_type().is_symlink())
                {
                    return Err(ErpError::Validation(
                        "source_dir ledger/events contains a symlinked segment".into(),
                    ));
                }
            }
        }
        let src_dot_bomcad = src_path.join(".bomcad");
        if fs::symlink_metadata(&src_dot_bomcad).is_ok() {
            let real_dot = verify_confined_real_dir(&src_dot_bomcad, &canon_ws).ok_or_else(|| {
                ErpError::Validation(
                    "source_dir .bomcad is symlinked or escapes workspace boundary".into(),
                )
            })?;
            if fs::symlink_metadata(real_dot.join("ledger.sqlite"))
                .ok()
                .is_some_and(|m| m.file_type().is_symlink())
            {
                return Err(ErpError::Validation(
                    "source_dir .bomcad/ledger.sqlite must not be a symlink".into(),
                ));
            }
        }

        let jsonl = JsonlSqliteStore::open(&src_path)?;
        let snapshot_events = jsonl.export_snapshot()?;

        let (target_path_str, graduated_count, total_server_events, new_mode) =
            if let Some(custom_target) = confined_target.as_deref() {
                let server = SqliteWalServerStore::open(custom_target)?;
                let n = server.graduate_from_jsonl(&jsonl)?;
                let total = server.latest_seq()?;
                preserve_private_permissions_at(&self.inner.workspace, Some(custom_target));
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

        self.preserve_private_permissions();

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CpqCacheDirStatus {
    Valid(PathBuf),
    Missing,
    SymlinkRejected,
}

/// RAII guard that enforces owner-only private workspace permissions on drop — including
/// early `?` error returns after partial SQLite/WAL/JSONL writes.
pub(crate) struct PrivatePermGuard<'a> {
    state: &'a AppState,
    extra_sqlite: Option<PathBuf>,
}

impl<'a> PrivatePermGuard<'a> {
    pub(crate) fn new(state: &'a AppState) -> Self {
        Self {
            state,
            extra_sqlite: None,
        }
    }

    pub(crate) fn with_extra_sqlite(state: &'a AppState, extra_sqlite: Option<PathBuf>) -> Self {
        Self {
            state,
            extra_sqlite,
        }
    }
}

impl Drop for PrivatePermGuard<'_> {
    fn drop(&mut self) {
        preserve_private_permissions_at(&self.state.inner.workspace, self.extra_sqlite.as_deref());
    }
}

/// Verifies `dir` is a real non-symlinked directory, that no path component from `canon_ws` to
/// `dir` is a symlink, and that `canonicalize(dir)` remains strictly confined under `canon_ws`.
pub(crate) fn verify_confined_real_dir(dir: &Path, canon_ws: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(dir).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let rel = dir.strip_prefix(canon_ws).ok()?;
    let mut cur = canon_ws.to_path_buf();
    for comp in rel.components() {
        match comp {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(seg) => {
                cur.push(seg);
                let m = fs::symlink_metadata(&cur).ok()?;
                if m.file_type().is_symlink() || !m.is_dir() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let canon = fs::canonicalize(dir).ok()?;
    if !canon.starts_with(canon_ws) {
        return None;
    }
    Some(canon)
}

#[cfg(unix)]
fn is_owner_only_path(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path)
        .ok()
        .is_some_and(|m| !m.file_type().is_symlink() && (m.permissions().mode() & 0o077) == 0)
}

#[cfg(unix)]
fn tighten_mode_if_regular(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !(meta.is_dir() || meta.is_file()) {
        return;
    }
    let cur = meta.permissions().mode() & 0o7777;
    // Clear group/other bits only — never widen owner-read-only modes such as 0400 or 0500.
    let tightened = cur & !0o077;
    if tightened != cur {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(tightened));
    }
}

#[cfg(unix)]
fn tighten_sqlite_and_sidecars(db_path: &Path) {
    tighten_mode_if_regular(db_path);
    if let Some(name) = db_path.file_name().and_then(|n| n.to_str())
        && let Some(parent) = db_path.parent()
    {
        for suffix in ["-wal", "-shm", "-journal"] {
            tighten_mode_if_regular(&parent.join(format!("{name}{suffix}")));
        }
    }
}

fn preserve_private_permissions_at(workspace: &Path, extra_sqlite: Option<&Path>) {
    #[cfg(unix)]
    {
        let canon_ws = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
        let db_path = canon_ws.join("server.sqlite");
        let tier1_db_private = verify_confined_real_dir(&canon_ws.join(".bomcad"), &canon_ws)
            .is_some_and(|d| is_owner_only_path(&d.join("ledger.sqlite")));
        let is_private_ws =
            is_owner_only_path(&canon_ws) || is_owner_only_path(&db_path) || tier1_db_private;

        // Decouple `extra_sqlite` privacy from workspace-wide privacy: graduating a public
        // workspace to a private custom `target_sqlite` tightens ONLY `extra_sqlite` (+ sidecars)
        // and never alters unrelated public workspace directories.
        if let Some(extra) = extra_sqlite {
            let extra_private = is_owner_only_path(extra)
                || extra.parent().is_some_and(is_owner_only_path);
            if is_private_ws || extra_private {
                tighten_sqlite_and_sidecars(extra);
            }
        }
        if !is_private_ws {
            return;
        }

        tighten_sqlite_and_sidecars(&db_path);

        let dot_bomcad = canon_ws.join(".bomcad");
        if let Some(real_dot_bomcad) = verify_confined_real_dir(&dot_bomcad, &canon_ws) {
            tighten_mode_if_regular(&real_dot_bomcad);
            tighten_sqlite_and_sidecars(&real_dot_bomcad.join("ledger.sqlite"));
            tighten_sqlite_and_sidecars(&real_dot_bomcad.join("auth.sqlite"));
            let cpq_cache = real_dot_bomcad.join("cpq-cache");
            if let Some(real_cpq) = verify_confined_real_dir(&cpq_cache, &canon_ws) {
                tighten_mode_if_regular(&real_cpq);
                if let Ok(entries) = fs::read_dir(&real_cpq) {
                    for entry in entries.flatten() {
                        tighten_mode_if_regular(&entry.path());
                    }
                }
            }
        }

        let ledger_dir = canon_ws.join("ledger");
        if let Some(real_ledger) = verify_confined_real_dir(&ledger_dir, &canon_ws) {
            tighten_mode_if_regular(&real_ledger);
            for sub in ["events", "checkpoints"] {
                let sub_dir = real_ledger.join(sub);
                if let Some(real_sub) = verify_confined_real_dir(&sub_dir, &canon_ws) {
                    tighten_mode_if_regular(&real_sub);
                    if let Ok(entries) = fs::read_dir(&real_sub) {
                        for entry in entries.flatten() {
                            let p = entry.path();
                            if let Some(real_child_dir) = verify_confined_real_dir(&p, &canon_ws) {
                                tighten_mode_if_regular(&real_child_dir);
                                if let Ok(inner) = fs::read_dir(&real_child_dir) {
                                    for child in inner.flatten() {
                                        tighten_mode_if_regular(&child.path());
                                    }
                                }
                            } else {
                                tighten_mode_if_regular(&p);
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (workspace, extra_sqlite);
    }
}

fn confine_workspace_path(
    canon_ws: &Path,
    requested: &Path,
    must_exist: bool,
    label: &str,
) -> ErpResult<PathBuf> {
    let raw_str = requested.to_string_lossy();
    if raw_str.trim().is_empty() || raw_str.contains('\0') {
        return Err(ErpError::Validation(format!(
            "{label} cannot be empty or contain NUL bytes"
        )));
    }
    for comp in requested.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err(ErpError::Validation(format!(
                "{label} must not contain '..' path traversal components"
            )));
        }
    }

    let rel: PathBuf = if requested.is_absolute() {
        if let Ok(r) = requested.strip_prefix(canon_ws) {
            r.to_path_buf()
        } else {
            let ancestors: Vec<&Path> = requested.ancestors().collect();
            let matched_root = ancestors.into_iter().rev().find(|anc| {
                fs::canonicalize(anc)
                    .ok()
                    .is_some_and(|c| c == canon_ws)
            });
            let Some(root) = matched_root else {
                return Err(ErpError::Validation(format!(
                    "{label} '{}' is outside the workspace boundary",
                    requested.display()
                )));
            };
            requested
                .strip_prefix(root)
                .map_err(|_| {
                    ErpError::Validation(format!(
                        "{label} '{}' is outside the workspace boundary",
                        requested.display()
                    ))
                })?
                .to_path_buf()
        }
    } else {
        requested.to_path_buf()
    };

    // Walk raw uncanonicalized components from `canon_ws` across BOTH existing and non-existing
    // branches so any intermediate, leaf, or dangling symlink inside the workspace is rejected.
    let mut cur = canon_ws.to_path_buf();
    let mut deepest_existing = canon_ws.to_path_buf();
    let mut missing_seen = false;
    for comp in rel.components() {
        match comp {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(seg) => {
                cur.push(seg);
                if missing_seen {
                    continue;
                }
                match fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(ErpError::Validation(format!(
                                "{label} must not traverse or target a symlink"
                            )));
                        }
                        deepest_existing = cur.clone();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if must_exist {
                            return Err(ErpError::Validation(format!(
                                "{label} '{}' does not exist inside workspace",
                                requested.display()
                            )));
                        }
                        missing_seen = true;
                    }
                    Err(e) => {
                        return Err(ErpError::Validation(format!(
                            "failed inspecting {label} '{}': {e}",
                            requested.display()
                        )));
                    }
                }
            }
            _ => {
                return Err(ErpError::Validation(format!(
                    "{label} '{}' contains unsupported path components",
                    requested.display()
                )));
            }
        }
    }

    if !missing_seen {
        let canon_target = fs::canonicalize(&cur).map_err(|e| {
            ErpError::Validation(format!(
                "failed resolving {label} '{}': {e}",
                requested.display()
            ))
        })?;
        if !canon_target.starts_with(canon_ws) {
            return Err(ErpError::Validation(format!(
                "{label} '{}' is outside the workspace boundary",
                requested.display()
            )));
        }
        return Ok(canon_target);
    }

    let canon_anc = fs::canonicalize(&deepest_existing).map_err(|e| {
        ErpError::Validation(format!(
            "failed resolving ancestor of {label} '{}': {e}",
            requested.display()
        ))
    })?;
    if !canon_anc.starts_with(canon_ws) {
        return Err(ErpError::Validation(format!(
            "{label} '{}' is outside the workspace boundary",
            requested.display()
        )));
    }
    let tail = cur.strip_prefix(&deepest_existing).map_err(|_| {
        ErpError::Validation(format!(
            "{label} '{}' is outside the workspace boundary",
            requested.display()
        ))
    })?;
    Ok(canon_anc.join(tail))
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

        let mut ch_runout = Characteristic::bilateral(
            "CH-SHAFT-RUNOUT",
            "Drive Shaft Radial Runout (mm)",
            dec_lit("0.02"),
            dec_lit("-0.02"),
            dec_lit("0.03"),
            Unit::Mm,
        );
        ch_runout.critical = true;

        let _ = qe.register_plan(InspectionPlan {
            id: plan_id,
            part_id,
            revision: rev,
            stage: InspectionStage::InProcess,
            title: "In-Process Shop-Floor 3D MES QA Plan".into(),
            characteristics: vec![
                ch_gap,
                ch_clearance,
                ch_torque,
                ch_hipot,
                ch_bore,
                ch_runout,
            ],
            required_digital_checks: Vec::new(),
            atex_certificate_ref: Some("TUV-ATEX-2026-VT600-01".into()),
        });
    }

    qe
}

/// Recursively applies a `field.part_replaced` event onto an [`AsBuiltComponent`] tree node,
/// preserving `originally_shipped_part_id` on the first field replacement.
fn apply_field_part_replacement_node(
    comp: &mut AsBuiltComponent,
    node_id: &str,
    new_part_id: &PartId,
    new_revision: &Revision,
    new_lot: &Option<LotId>,
    new_serial: &Option<SerialNo>,
    new_firmware: &Option<String>,
) -> bool {
    if comp.node_id == node_id {
        if comp.originally_shipped_part_id.is_none() {
            comp.originally_shipped_part_id = Some(comp.part_id.clone());
        }
        comp.part_id = new_part_id.clone();
        comp.revision = new_revision.clone();
        if new_lot.is_some() {
            comp.lot_id = new_lot.clone();
        }
        if new_serial.is_some() {
            comp.serial_no = new_serial.clone();
        }
        if new_firmware.is_some() {
            comp.firmware_version = new_firmware.clone();
        }
        return true;
    }
    for child in &mut comp.children {
        if apply_field_part_replacement_node(
            child,
            node_id,
            new_part_id,
            new_revision,
            new_lot,
            new_serial,
            new_firmware,
        ) {
            return true;
        }
    }
    false
}

/// Hydrates installed field digital-twin assets from `snapshot.field_assets` and deterministically
/// replays all persisted `field.*` events (`field.asset_registered`, `field.spare_resolved`,
/// `field.service_recorded`, `field.part_replaced`) from `store` so service history, field
/// replacements, and sequential quote/service IDs survive server restarts cleanly.
fn hydrate_field_assets(
    store: &dyn EventStore,
    snapshot: &ErpStateSnapshot,
) -> Vec<InstalledAsset> {
    let mut assets = snapshot.field_assets.clone();
    let Ok(events) = store.query(&EventFilter {
        aggregate_type: Some("field".to_string()),
        ..Default::default()
    }) else {
        return assets;
    };

    for ev in events {
        match ev.event_type.as_str() {
            "field.asset_registered" => {
                if let Ok(reg) = serde_json::from_value::<InstalledAsset>(ev.payload)
                    && ev.company == reg.company
                    && ev.plant.as_ref() == Some(&reg.plant)
                    && !assets.iter().any(|a| a.serial_no == reg.serial_no)
                {
                    assets.push(reg);
                }
            }
            "field.spare_resolved" | "field.service_recorded" => {
                if let Ok(rec) = serde_json::from_value::<ServiceRecord>(ev.payload)
                    && let Some(asset) = assets.iter_mut().find(|a| {
                        a.serial_no.as_str() == ev.aggregate_id
                            && ev.company == a.company
                            && ev.plant.as_ref() == Some(&a.plant)
                    })
                    && !asset
                        .service_history
                        .iter()
                        .any(|existing| existing.service_id == rec.service_id)
                {
                    asset.service_history.push(rec);
                }
            }
            "field.part_replaced" => {
                if let Ok(rec) = serde_json::from_value::<ServiceRecord>(ev.payload)
                    && let Some(asset) = assets.iter_mut().find(|a| {
                        a.serial_no.as_str() == ev.aggregate_id
                            && ev.company == a.company
                            && ev.plant.as_ref() == Some(&a.plant)
                    })
                    && !asset
                        .service_history
                        .iter()
                        .any(|existing| existing.service_id == rec.service_id)
                {
                    if let (Some(node_id), Some(new_part), Some(new_rev)) =
                        (&rec.node_id, &rec.new_part_id, &rec.new_revision)
                    {
                        for root in &mut asset.as_built_bom {
                            if apply_field_part_replacement_node(
                                root,
                                node_id,
                                new_part,
                                new_rev,
                                &rec.installed_lot_id,
                                &rec.installed_serial_no,
                                &rec.firmware_version,
                            ) {
                                break;
                            }
                        }
                    }
                    asset.service_history.push(rec);
                }
            }
            _ => {}
        }
    }

    assets
}

/// Optional environment variable overriding the durable `/api/v2/*` platform data directory.
pub const ENV_DATA_DIR: &str = "BOMCAD_DATA_DIR";

/// Computes a deterministic, persistent per-workspace app data directory so read-only CAD Git
/// repositories remain untouched while `/api/v2/*` tenants and auth data survive restarts.
fn deterministic_v2_data_dir(canonical_workspace: &Path) -> PathBuf {
    let digest = Sha256::digest(canonical_workspace.to_string_lossy().as_bytes());
    let mut prefix = String::with_capacity(24);
    for b in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut prefix, "{b:02x}");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("bomcad")
            .join("v2-workspaces")
            .join(prefix)
    } else {
        std::env::temp_dir()
            .join("bomcad-v2-workspaces")
            .join(prefix)
    }
}

/// Resolves the durable `/api/v2/*` storage root for `workspace`.
///
/// Never falls back to an ephemeral `tempfile::TempDir` that auto-deletes on `Drop`:
/// 1. Honors `BOMCAD_DATA_DIR` when set and non-empty.
/// 2. Uses `<workspace>/.bomcad` whenever `<workspace>/.bomcad/v2` already exists OR when
///    opening a non-bare-CAD workspace with assets enabled (validating `.bomcad` is not a symlink).
/// 3. Uses a deterministic per-workspace app data directory under `$HOME/.local/share/bomcad/v2-workspaces/<hash>`
///    when opening a bare CAD Git repository read-only (keeping zero bytes written inside the CAD repo).
fn resolve_durable_v2_root(
    workspace: &Path,
    serve_assets: bool,
    is_hsm_checkout: bool,
    has_server_sqlite: bool,
    has_tier1_events: bool,
) -> Result<PathBuf> {
    if let Some(raw_dir) = std::env::var_os(ENV_DATA_DIR).filter(|v| !v.is_empty()) {
        let dir = PathBuf::from(raw_dir);
        if let Ok(meta) = fs::symlink_metadata(&dir)
            && (meta.file_type().is_symlink() || !meta.is_dir())
        {
            anyhow::bail!(
                "refusing symlinked or non-directory {ENV_DATA_DIR} path {}",
                dir.display()
            );
        }
        return Ok(dir);
    }

    let dot_bomcad = workspace.join(".bomcad");
    let has_existing_v2 = match fs::symlink_metadata(&dot_bomcad) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                anyhow::bail!(
                    "refusing symlinked or non-directory workspace .bomcad dir {}",
                    dot_bomcad.display()
                );
            }
            let canon_dot = fs::canonicalize(&dot_bomcad).with_context(|| {
                format!("canonicalizing workspace .bomcad dir {}", dot_bomcad.display())
            })?;
            if !canon_dot.starts_with(workspace) {
                anyhow::bail!(
                    "workspace .bomcad dir {} escapes workspace boundary",
                    dot_bomcad.display()
                );
            }
            let v2_sub = canon_dot.join("v2");
            match fs::symlink_metadata(&v2_sub) {
                Ok(v2_meta) => {
                    if v2_meta.file_type().is_symlink() {
                        anyhow::bail!(
                            "refusing symlinked workspace .bomcad/v2 dir {}",
                            v2_sub.display()
                        );
                    }
                    v2_meta.is_dir()
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    return Err(e).with_context(|| format!("inspecting {}", v2_sub.display()));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(e).with_context(|| format!("inspecting {}", dot_bomcad.display()));
        }
    };

    let is_bare_cad_git_project = is_hsm_checkout
        || (!has_server_sqlite
            && !has_tier1_events
            && !has_existing_v2
            && (workspace.join(".git").exists()
                || workspace.join("parts.json").is_file()
                || workspace.join("bomcad.toml").is_file()
                || workspace.join("project.toml").is_file()));

    if has_existing_v2 || (serve_assets && !is_bare_cad_git_project) {
        if !dot_bomcad.exists() {
            match fs::create_dir(&dot_bomcad) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::PermissionDenied
                            | std::io::ErrorKind::ReadOnlyFilesystem
                    ) =>
                {
                    return Ok(deterministic_v2_data_dir(workspace));
                }
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("creating {}", dot_bomcad.display()));
                }
            }
        }
        let verified = verify_confined_real_dir(&dot_bomcad, workspace).ok_or_else(|| {
            anyhow::anyhow!(
                "workspace .bomcad dir {} is symlinked or escapes workspace boundary",
                dot_bomcad.display()
            )
        })?;
        return Ok(verified);
    }

    Ok(deterministic_v2_data_dir(workspace))
}
