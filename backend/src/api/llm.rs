use std::collections::BTreeMap;
use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::ai::router::{LlmRouter, LlmSettings, ProviderConfig, UpdateLlmSettingsRequest};
use crate::ai::{
    LlmError, LlmRequest, ProviderMetadata, SpendTier, extract_json_value, is_supported_provider,
    supported_providers_metadata, truncate_preview,
};
use crate::state::AppState;

const DEFAULT_TEST_PROMPT: &str = r#"Reply with JSON {"ok": true}"#;

#[derive(Debug, Serialize)]
pub struct ApiErrorResponse {
    pub error: String,
}

#[derive(Debug, Serialize)]
pub struct LlmSettingsResponse {
    pub default_provider: String,
    pub bridge_url: String,
    pub bridge_token_configured: bool,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub tier_models: BTreeMap<String, String>,
    pub supported_providers: Vec<ProviderMetadata>,
    pub updated_at: DateTime<Utc>,
}

impl LlmSettingsResponse {
    fn from_settings(settings: LlmSettings, bridge_token_configured: bool) -> Self {
        let masked = settings.masked();
        Self {
            default_provider: masked.default_provider,
            bridge_url: masked.bridge_url,
            bridge_token_configured,
            providers: masked.providers,
            tier_models: masked.tier_models,
            supported_providers: supported_providers_metadata(),
            updated_at: masked.updated_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct BridgeHealthResponse {
    pub status: &'static str,
    pub reachable: bool,
    pub bridge_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_cli: Option<String>,
    pub available_clis: BTreeMap<String, bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mock: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct LlmTestRequest {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub json_mode: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct LlmTestResponse {
    pub ok: bool,
    pub provider: String,
    pub model: Option<String>,
    pub duration_ms: u64,
    pub preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parsed_json: Option<serde_json::Value>,
    pub error: Option<String>,
}

fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(ApiErrorResponse { error: message.into() })).into_response()
}

pub async fn get_settings(State(state): State<AppState>) -> Response {
    let router = LlmRouter::new(state.db.clone(), &state.config);
    match router.load_settings().await {
        Ok(settings) => (
            StatusCode::OK,
            Json(LlmSettingsResponse::from_settings(
                settings,
                router.bridge_token_configured(),
            )),
        )
            .into_response(),
        Err(err) => {
            warn!(error = %err, "Failed to load LLM settings");
            error_response(StatusCode::SERVICE_UNAVAILABLE, err.to_string())
        }
    }
}

pub async fn update_settings(
    State(state): State<AppState>,
    Json(payload): Json<UpdateLlmSettingsRequest>,
) -> Response {
    let router = LlmRouter::new(state.db.clone(), &state.config);
    match router.save_settings(payload).await {
        Ok(settings) => (
            StatusCode::OK,
            Json(LlmSettingsResponse::from_settings(
                settings,
                router.bridge_token_configured(),
            )),
        )
            .into_response(),
        Err(err @ (LlmError::InvalidProvider(_) | LlmError::InvalidConfig(_))) => {
            error_response(StatusCode::BAD_REQUEST, err.to_string())
        }
        Err(err) => {
            warn!(error = %err, "Failed to save LLM settings");
            error_response(StatusCode::SERVICE_UNAVAILABLE, err.to_string())
        }
    }
}

pub async fn bridge_health(State(state): State<AppState>) -> Response {
    let router = LlmRouter::new(state.db.clone(), &state.config);
    let settings = router.load_settings_or_default().await;
    let bridge_url = settings.bridge_url;

    match router.bridge_health().await {
        Ok((url, payload, latency_ms)) => (
            StatusCode::OK,
            Json(BridgeHealthResponse {
                status: "ok",
                reachable: true,
                bridge_url: url,
                default_cli: payload.default_cli,
                available_clis: payload.available_clis,
                latency_ms: Some(latency_ms),
                mock: payload.mock,
                error: None,
            }),
        )
            .into_response(),
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(BridgeHealthResponse {
                status: "unreachable",
                reachable: false,
                bridge_url,
                default_cli: None,
                available_clis: BTreeMap::new(),
                latency_ms: None,
                mock: None,
                error: Some(err.to_string()),
            }),
        )
            .into_response(),
    }
}

pub async fn test_llm(
    State(state): State<AppState>,
    body: Option<Json<LlmTestRequest>>,
) -> Response {
    let req_body = body.map(|Json(v)| v).unwrap_or_default();

    if let Some(ref provider) = req_body.provider {
        let trimmed = provider.trim();
        if !trimmed.is_empty() && !is_supported_provider(trimmed) {
            return error_response(
                StatusCode::BAD_REQUEST,
                format!("Unsupported LLM provider: {trimmed}"),
            );
        }
    }

    let router = LlmRouter::new(state.db.clone(), &state.config);
    let settings = match router.load_settings().await {
        Ok(s) => s,
        Err(err) => {
            warn!(error = %err, "Failed to load LLM settings for /api/llm/test");
            return error_response(StatusCode::SERVICE_UNAVAILABLE, err.to_string());
        }
    };

    let target_provider = req_body
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or(&settings.default_provider)
        .to_string();

    let prompt = req_body
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or(DEFAULT_TEST_PROMPT)
        .to_string();

    let json_mode = req_body.json_mode.unwrap_or(true);
    let mut llm_request = LlmRequest::new(prompt)
        .with_tier(SpendTier::Economy)
        .with_json_mode(json_mode)
        .with_provider_override(target_provider.clone());
    llm_request.max_tokens = Some(128);
    if let Some(model) = req_body
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        llm_request.model_override = Some(model.to_string());
    }

    let started = Instant::now();
    match router.complete_with_settings(&settings, &llm_request).await {
        Ok(resp) => {
            let parsed_json = if json_mode {
                extract_json_value(&resp.text).ok()
            } else {
                None
            };
            (
                StatusCode::OK,
                Json(LlmTestResponse {
                    ok: true,
                    provider: resp.provider,
                    model: Some(resp.model),
                    duration_ms: resp.duration_ms,
                    preview: Some(truncate_preview(resp.text.trim(), 300)),
                    parsed_json,
                    error: None,
                }),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::OK,
            Json(LlmTestResponse {
                ok: false,
                provider: target_provider,
                model: llm_request.model_override,
                duration_ms: started.elapsed().as_millis() as u64,
                preview: None,
                parsed_json: None,
                error: Some(err.to_string()),
            }),
        )
            .into_response(),
    }
}
