//! Multi-user Horizon 4 BOMCAD ERP HTTP + SSE server (`bomcad-server`).
//!
//! Hydrates any Enterprise Workspace (`server.sqlite` via `SqliteWalServerStore`, Tier 1
//! `JsonlSqliteStore`, or read-only local project folder including `homesodamachine`) and serves
//! 100% live reconciled Wave 1–2 Rust ERP engines over REST JSON + Server-Sent Events + static
//! browser workbench & 3D `<bomcad-viewer>` assets.

pub mod books_routes;
mod engineering;
pub mod odata_rbac;
pub mod ops_api;
pub mod phase2_ops;
pub mod phase2_routes;
pub mod phase2_state;
pub mod phase3_routes;
pub mod rbac;
mod review;
pub mod routes;
pub mod state;
pub mod v2;
pub mod workspace;

use std::net::SocketAddr;

use anyhow::{Context, Result};
use tokio::net::TcpListener;

pub use ops_api::{
    AtpRequest, ConfiguratorFamilyInfo, CpqConfigureResponse, OverviewPayload, WhatIfRequest,
    WhatIfResponse, compute_overview, compute_overview_for_actor, filter_sap_audit_value_for_actor,
    list_configurator_families, run_cpq_configure, run_hsm_reconciliation, run_multi_plant_atp,
    run_multi_plant_atp_for_actor, run_what_if, run_what_if_for_actor, validate_compliance_bytes,
    validate_compliance_bytes_with_hint, validate_us_sales_tax_return,
};
pub use phase2_ops::{
    ApprovalQueueView, PdfCatalogEntry, RunInvoiceMatchInput, RunShortageCopilotInput,
    WireSampleView, WireSamplesResponse, build_docs_catalog, build_docs_catalog_for_actor,
    collect_wire_samples, collect_wire_samples_for_actor, inspect_approval_queue,
    inspect_approval_queue_for_actor, load_or_generate_pdf, load_or_generate_pdf_for_actor,
    parse_wire_payload, run_invoice_match_copilot_live, run_sap_repair_copilot_live,
    run_shortage_copilot_live, summarize_queue_for_actor,
};
pub use phase2_state::{
    GeneratedPdfDoc, GeneratedWireFile, MaintenancePhase2Snapshot, MesDispatchedItemView,
    MesPhase2Snapshot, MesStationOverlayRecord, Phase2StateSnapshot, WirePhase2Snapshot,
    WmsPhase2Snapshot, build_live_odata_dataset, load_sap_landscape_from_workspace,
};
pub use rbac::{
    DefaultActorConfig, authorize, extract_actor, extract_actor_for_state, parse_role,
};
pub use routes::build_router;
pub use state::{AppState, GraduationOutcome, ServerConfig, WorkspaceMode};
pub use v2::{V2State, v2_router};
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
    let state = AppState::open(config.with_v2_port(port))?;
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
    if state.inner.v2.auth.mode().is_local_single_owner()
        && let Some(token) = state.inner.v2.loopback_token()
    {
        eprintln!("Open in browser (auto sign-in): http://{bound}/?loopback_token={token}");
    }
    serve_on_listener(listener, state).await
}
