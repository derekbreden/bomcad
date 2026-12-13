//! Wave 3 unified `ProposalBus` HTTP routes (owned exclusively by S4-HARNESS-MCP).

use std::sync::Arc;

use axum::Router;

use super::V2State;

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
}
