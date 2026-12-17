pub mod health;
pub mod llm;

use axum::Router;
use axum::routing::{get, post};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health::health))
        .route("/health/db", get(health::health_db))
        .route("/events", get(health::sse_events))
        .route("/llm/settings", get(llm::get_settings).put(llm::update_settings))
        .route("/llm/bridge/health", get(llm::bridge_health))
        .route("/llm/test", post(llm::test_llm))
}
