//! Multi-user Horizon 4 BOMCAD ERP HTTP + SSE server (`bomcad-server`).
//!
//! Hydrates any Enterprise Workspace (`server.sqlite` via `SqliteWalServerStore`, Tier 1
//! `JsonlSqliteStore`, or read-only local project folder including `homesodamachine`) and serves
//! 100% live reconciled Wave 1–2 Rust ERP engines over REST JSON + Server-Sent Events + static
//! browser workbench & 3D `<bomcad-viewer>` assets.

pub mod ops_api;
pub mod phase2_ops;
pub mod phase2_routes;
pub mod phase2_state;
pub mod rbac;
pub mod routes;
pub mod state;
pub mod workspace;

use std::net::SocketAddr;

use anyhow::{Context, Result};
use tokio::net::TcpListener;

pub use ops_api::{
    AtpRequest, ConfiguratorFamilyInfo, CpqConfigureResponse, OverviewPayload, WhatIfRequest,
    WhatIfResponse, compute_overview, list_configurator_families, run_cpq_configure,
    run_hsm_reconciliation, run_multi_plant_atp, run_what_if, validate_compliance_bytes,
    validate_compliance_bytes_with_hint,
};
pub use phase2_ops::{
    ApprovalQueueView, PdfCatalogEntry, RunInvoiceMatchInput, RunShortageCopilotInput,
    WireSampleView, WireSamplesResponse, build_docs_catalog, collect_wire_samples,
    inspect_approval_queue, load_or_generate_pdf, parse_wire_payload,
    run_invoice_match_copilot_live, run_sap_repair_copilot_live, run_shortage_copilot_live,
};
pub use phase2_state::{
    GeneratedPdfDoc, GeneratedWireFile, MaintenancePhase2Snapshot, MesDispatchedItemView,
    MesPhase2Snapshot, MesStationOverlayRecord, Phase2StateSnapshot, WirePhase2Snapshot,
    WmsPhase2Snapshot, build_live_odata_dataset, load_sap_landscape_from_workspace,
};
pub use rbac::{DefaultActorConfig, authorize, extract_actor, parse_role};
pub use routes::build_router;
pub use state::{AppState, GraduationOutcome, ServerConfig, WorkspaceMode};
pub use workspace::{
    ComplianceRecord, DEFAULT_HSM_PATH, EcoMeshPair, ErpStateSnapshot, FiscalYearSummary,
    FxRateList, detect_hsm_root,
};

/// Serves the BOMCAD ERP HTTP + SSE server on an already-bound [`TcpListener`].
pub async fn serve_on_listener(listener: TcpListener, state: AppState) -> Result<()> {
    let router = build_router(state);
    axum::serve(listener, router)
        .await
        .context("bomcad-server HTTP server exited with error")
}

/// Opens `config`, binds `host:port`, prints the live endpoint summary, and serves forever.
pub async fn serve(config: ServerConfig, host: &str, port: u16) -> Result<()> {
    let state = AppState::open(config)?;
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .with_context(|| format!("invalid bind address '{host}:{port}'"))?;
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    let bound = listener.local_addr()?;
    eprintln!(
        "bomcad-server listening on http://{bound} · workspace={} · mode={}",
        state.inner.workspace.display(),
        state.mode().as_str()
    );
    serve_on_listener(listener, state).await
}
