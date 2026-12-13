//! Public minimal O(1) liveness endpoint for `/api/v2/health`.
//!
//! Emits ZERO host filesystem paths, ZERO tenant names, and ZERO user emails.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;

use crate::v2::middleware::{ApiV2Result, ok_v2};
use crate::v2::state::V2State;

/// Returns `true` when zero registered human users exist in `auth.sqlite`
/// (excluding synthetic locked system accounts whose `password_hash = '!'`).
fn check_needs_setup(state: &V2State) -> bool {
    let Some(db_path) = state.auth.store().path() else {
        return false;
    };
    let Ok(conn) = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    let _ = conn.busy_timeout(Duration::from_millis(250));
    let _ = conn.execute_batch("PRAGMA query_only = ON;");
    let has_human_user: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE password_hash != '!' LIMIT 1)",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    !has_human_user
}

/// `GET /api/v2/health` — public minimal O(1) liveness check.
pub async fn get_health(State(state): State<Arc<V2State>>) -> ApiV2Result {
    ok_v2(json!({
        "status": "ok",
        "api_version": "v2",
        "version": env!("CARGO_PKG_VERSION"),
        "auth_mode": state.auth_mode_label(),
        "storage_backend": "sqlite_wal",
        "loopback_enabled": state.auth.mode().is_local_single_owner(),
        "needs_setup": check_needs_setup(&state),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use bomcad_auth::AuthMode;
    use serde_json::Value;

    async fn read_health(state: &Arc<V2State>) -> Value {
        let resp = get_health(State(Arc::clone(state)))
            .await
            .expect("health ok");
        let bytes = to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("read health body");
        serde_json::from_slice(&bytes).expect("parse health json")
    }

    #[tokio::test]
    async fn health_reports_needs_setup_until_first_human_user_registers() {
        let local_state = Arc::new(V2State::open_in_temp(3480).expect("local v2 state"));
        let h0 = read_health(&local_state).await;
        assert_eq!(h0["data"]["needs_setup"], true);

        local_state
            .auth
            .register_user("owner@example.com", "Owner", "StrongPass!2026")
            .expect("register human user");
        let h1 = read_health(&local_state).await;
        assert_eq!(h1["data"]["needs_setup"], false);

        let multi_state = Arc::new(
            V2State::open_in_temp_with_mode(Some(AuthMode::MultiUser), 3480)
                .expect("multi v2 state"),
        );
        let m0 = read_health(&multi_state).await;
        assert_eq!(m0["data"]["needs_setup"], true);

        multi_state
            .auth
            .register_user("first@example.com", "First User", "StrongPass!2026")
            .expect("register multi-user");
        let m1 = read_health(&multi_state).await;
        assert_eq!(m1["data"]["needs_setup"], false);
    }
}
