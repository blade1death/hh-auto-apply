pub mod ai;
pub mod api;
pub mod applier;
pub mod collectors;
pub mod config;
pub mod events;
pub mod state;

use axum::Json;
use axum::Router;
use axum::routing::get;
use serde::Serialize;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::api::health::{SERVICE_NAME, SERVICE_VERSION};
use crate::state::AppState;

#[derive(Debug, Serialize)]
struct RootPlaceholder {
    service: &'static str,
    version: &'static str,
    status: &'static str,
    message: &'static str,
    endpoints: &'static [&'static str],
}

async fn root_placeholder() -> Json<RootPlaceholder> {
    Json(RootPlaceholder {
        service: SERVICE_NAME,
        version: SERVICE_VERSION,
        status: "ok",
        message: "Career Hub API is running. Mount STATIC_DIR to serve the web UI.",
        endpoints: &[
            "/api/health",
            "/api/health/db",
            "/api/events",
            "/api/hh/accounts",
            "/api/hh/collect",
            "/api/vacancies",
            "/api/llm/settings",
            "/api/llm/bridge/health",
            "/api/llm/test",
        ],
    })
}

pub fn build_router(state: AppState) -> Router {
    let api_router = api::router();

    let mut router = Router::new().nest("/api", api_router);

    let has_static_dir = state
        .config
        .static_dir
        .as_ref()
        .is_some_and(|dir| dir.is_dir());

    if let Some(static_dir) = state.config.static_dir.as_ref().filter(|_| has_static_dir) {
        let index_path = static_dir.join("index.html");
        let service = ServeDir::new(static_dir).not_found_service(ServeFile::new(index_path));
        router = router.fallback_service(service);
    } else {
        router = router.route("/", get(root_placeholder));
    }

    router
        .with_state(state)
        .layer(CompressionLayer::new())
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .layer(TraceLayer::new_for_http())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use sqlx::postgres::PgPoolOptions;
    use tower::ServiceExt;

    fn test_state() -> AppState {
        let cfg = Config {
            database_url: "postgres://career:career@127.0.0.1:1/career_hub".to_string(),
            app_host: "127.0.0.1".to_string(),
            app_port: 8080,
            worker_url: "http://career-ops-worker:3100".to_string(),
            agy_bridge_url: "http://host.docker.internal:8099".to_string(),
            agy_bridge_token: None,
            static_dir: None,
        };
        let pool = PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(500))
            .connect_lazy(&cfg.database_url)
            .expect("lazy pool creation should succeed");
        AppState::new(pool, cfg)
    }

    #[tokio::test]
    async fn api_health_returns_ok_json() {
        let app = build_router(test_state());
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(body["service"], "career-hub");
        assert!(body["version"].is_string());
    }

    #[tokio::test]
    async fn root_returns_placeholder_when_static_dir_absent() {
        let app = build_router(test_state());
        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["service"], "career-hub");
        assert_eq!(body["status"], "ok");
    }

    #[tokio::test]
    async fn api_events_returns_sse_content_type() {
        let app = build_router(test_state());
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/events")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            content_type.starts_with("text/event-stream"),
            "unexpected content-type: {content_type}"
        );
    }

    #[tokio::test]
    async fn api_health_db_returns_503_when_db_unreachable() {
        let app = build_router(test_state());
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/health/db")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["status"], "error");
        assert_eq!(body["db"], "disconnected");
        assert_eq!(body["pg_trgm"], false);
    }

    #[tokio::test]
    async fn api_llm_bridge_health_reports_ok_against_mock_bridge() {
        let mock_bridge = Router::new().route(
            "/health",
            get(|| async {
                Json(serde_json::json!({
                    "status": "ok",
                    "defaultCli": "agy",
                    "availableClis": { "agy": true, "claude": false }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock_bridge).await.unwrap();
        });

        let cfg = Config {
            database_url: "postgres://career:career@127.0.0.1:1/career_hub".to_string(),
            app_host: "127.0.0.1".to_string(),
            app_port: 8080,
            worker_url: "http://career-ops-worker:3100".to_string(),
            agy_bridge_url: format!("http://{addr}"),
            agy_bridge_token: None,
            static_dir: None,
        };
        let pool = PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(200))
            .connect_lazy(&cfg.database_url)
            .unwrap();
        let app = build_router(AppState::new(pool, cfg));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/llm/bridge/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(body["reachable"], true);
        assert_eq!(body["available_clis"]["agy"], true);
    }

    #[tokio::test]
    async fn api_llm_test_rejects_unknown_provider() {
        let app = build_router(test_state());
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/llm/test")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provider":"nonexistent"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
