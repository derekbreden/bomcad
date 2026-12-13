//! Wave 3 external integration & webhook HTTP routes (owned exclusively by S5-INTEGRATIONS).

use std::sync::Arc;

use axum::Router;

use super::V2State;

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
}
