use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::caller::PublicContext;
use crate::contract::openapi_json as generate_openapi_json;
use crate::envelope::{ApiOk, ApiResult, RawJson};
use crate::routes::route_table;

#[derive(Debug, Serialize)]
pub struct HealthStatus {
    pub status: &'static str,
    pub version: &'static str,
}

/// Raw OpenAPI 3.1.0 JSON document wrapper returned directly without an envelope.
#[derive(Debug, Serialize)]
pub struct OpenApiDocument(pub JsonValue);

pub async fn health(_ctx: PublicContext) -> ApiResult<HealthStatus> {
    Ok(ApiOk::ok(HealthStatus {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    }))
}

pub async fn openapi_json(_ctx: PublicContext) -> RawJson<OpenApiDocument> {
    RawJson(OpenApiDocument(generate_openapi_json(&route_table())))
}
