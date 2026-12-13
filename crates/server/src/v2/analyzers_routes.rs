//! Wave 3 deterministic analyzer HTTP routes (owned exclusively by S4-HARNESS-MCP).

use std::sync::Arc;

use axum::Router;

use super::V2State;

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
}
