use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::caller::PublicContext;
use crate::contract::openapi_json as generate_openapi_json;
use crate::envelope::{ApiOk, ApiResult, RawJson};
use crate::routes::route_table;
use crate::state::App;

#[derive(Debug, Serialize)]
pub struct HealthStatus {
    pub status: &'static str,
    pub version: &'static str,
    pub auth_mode: &'static str,
    pub storage_backend: &'static str,
    pub loopback_enabled: bool,
    pub needs_setup: bool,
    pub hosted: bool,
}

/// Raw OpenAPI 3.1.0 JSON document wrapper returned directly without an envelope.
#[derive(Debug, Serialize)]
pub struct OpenApiDocument(pub JsonValue);

fn check_needs_setup(app: &App) -> bool {
    let Some(db_path) = app.auth().store().path() else {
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

pub async fn health(ctx: PublicContext) -> ApiResult<HealthStatus> {
    let loopback_enabled = ctx.app.auth().mode().is_local_single_owner();
    Ok(ApiOk::ok(HealthStatus {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        auth_mode: ctx.app.auth_mode_label(),
        storage_backend: "sqlite_wal",
        loopback_enabled,
        needs_setup: check_needs_setup(&ctx.app),
        hosted: ctx.app.auth().store().hosted_owner().is_some(),
    }))
}

pub async fn openapi_json(_ctx: PublicContext) -> RawJson<OpenApiDocument> {
    RawJson(OpenApiDocument(generate_openapi_json(&route_table())))
}
