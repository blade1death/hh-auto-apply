use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::{self, Stream};
use serde::Serialize;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tracing::warn;

use crate::events::ServerEvent;
use crate::state::AppState;

pub const SERVICE_NAME: &str = "career-hub";
pub const SERVICE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub service: &'static str,
}

#[derive(Debug, Serialize)]
pub struct DbHealthResponse {
    pub status: &'static str,
    pub db: &'static str,
    pub pg_trgm: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: SERVICE_VERSION,
        service: SERVICE_NAME,
    })
}

pub async fn health_db(State(state): State<AppState>) -> impl IntoResponse {
    let ping_result: Result<(i32,), sqlx::Error> =
        sqlx::query_as("SELECT 1").fetch_one(&state.db).await;

    if let Err(err) = ping_result {
        warn!(error = %err, "Database health check failed on SELECT 1");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(DbHealthResponse {
                status: "error",
                db: "disconnected",
                pg_trgm: false,
                error: Some(err.to_string()),
            }),
        );
    }

    let trgm_result: Result<(bool,), sqlx::Error> = sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm')",
    )
    .fetch_one(&state.db)
    .await;

    match trgm_result {
        Ok((pg_trgm,)) => {
            let status_code = if pg_trgm {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            (
                status_code,
                Json(DbHealthResponse {
                    status: if pg_trgm { "ok" } else { "degraded" },
                    db: "connected",
                    pg_trgm,
                    error: if pg_trgm {
                        None
                    } else {
                        Some("pg_trgm extension is not enabled".to_string())
                    },
                }),
            )
        }
        Err(err) => {
            warn!(error = %err, "Database health check failed checking pg_trgm");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(DbHealthResponse {
                    status: "error",
                    db: "disconnected",
                    pg_trgm: false,
                    error: Some(err.to_string()),
                }),
            )
        }
    }
}

pub async fn sse_events(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let initial_event = ServerEvent::heartbeat();
    let initial_payload =
        serde_json::to_string(&initial_event).unwrap_or_else(|_| r#"{"type":"heartbeat"}"#.into());
    let initial = stream::once(async move {
        Ok::<Event, Infallible>(
            Event::default()
                .event(initial_event.event_name())
                .data(initial_payload),
        )
    });

    let rx = state.subscribe_events();
    let live = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(event) => {
            let name = event.event_name();
            match serde_json::to_string(&event) {
                Ok(data) => Some(Ok::<Event, Infallible>(
                    Event::default().event(name).data(data),
                )),
                Err(_) => None,
            }
        }
        Err(_) => None,
    });

    let combined = initial.chain(live);

    Sse::new(combined).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    )
}
