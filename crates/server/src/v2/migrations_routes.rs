//! Wave 3 QuickBooks / SAP migration HTTP routes (owned exclusively by S5-INTEGRATIONS).

use std::sync::Arc;

use axum::Router;

use super::V2State;

pub fn router() -> Router<Arc<V2State>> {
    Router::new()
}
