pub mod health;
pub mod hh;
pub mod llm;

use axum::Router;
use axum::routing::{get, post, put};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health::health))
        .route("/health/db", get(health::health_db))
        .route("/events", get(health::sse_events))
        .route(
            "/hh/accounts",
            get(hh::list_accounts).post(hh::create_account),
        )
        .route(
            "/hh/accounts/{id}",
            put(hh::update_account).delete(hh::delete_account),
        )
        .route("/hh/accounts/{id}/cookies", post(hh::import_cookies))
        .route("/hh/accounts/{id}/sync-resumes", post(hh::sync_resumes))
        .route("/hh/collect", post(hh::collect_hh_vacancies))
        .route("/vacancies", get(hh::list_vacancies))
        .route("/llm/settings", get(llm::get_settings).put(llm::update_settings))
        .route("/llm/bridge/health", get(llm::bridge_health))
        .route("/llm/test", post(llm::test_llm))
}
