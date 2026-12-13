//! Public minimal O(1) liveness endpoint for `/api/v2/health`.
//!
//! Emits ZERO host filesystem paths, ZERO tenant names, and executes ZERO database scans.

use std::sync::Arc;

use axum::extract::State;
use serde_json::json;

use crate::v2::middleware::{ApiV2Result, ok_v2};
use crate::v2::state::V2State;

/// `GET /api/v2/health` — public minimal O(1) liveness check.
pub async fn get_health(State(state): State<Arc<V2State>>) -> ApiV2Result {
    ok_v2(json!({
        "status": "ok",
        "api_version": "v2",
        "version": env!("CARGO_PKG_VERSION"),
        "auth_mode": state.auth_mode_label(),
        "storage_backend": "sqlite_wal",
        "loopback_enabled": state.auth.mode().is_local_single_owner(),
    }))
}
