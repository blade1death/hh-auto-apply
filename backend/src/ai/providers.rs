use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ai::{LlmError, LlmProvider, LlmRequest, LlmResponse, TokenUsage, truncate_preview};

pub const DEFAULT_BRIDGE_TIMEOUT_MS: u64 = 120_000;
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";
pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeHealthPayload {
    pub status: String,
    #[serde(default)]
    pub available_clis: BTreeMap<String, bool>,
    #[serde(default)]
    pub default_cli: Option<String>,
    #[serde(default)]
    pub mock: Option<bool>,
}

pub async fn check_bridge_health(
    client: &Client,
    bridge_url: &str,
    bridge_token: Option<&str>,
) -> Result<(BridgeHealthPayload, u64), LlmError> {
    let url = format!("{}/health", bridge_url.trim_end_matches('/'));
    let started = Instant::now();

    let mut req = client.get(&url).timeout(Duration::from_secs(5));
    if let Some(token) = bridge_token.filter(|t| !t.trim().is_empty()) {
        req = req.bearer_auth(token.trim());
    }

    let resp = req.send().await?;
    let status = resp.status();
    let elapsed_ms = started.elapsed().as_millis() as u64;

    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(LlmError::ProviderError {
            provider: "agy-bridge".to_string(),
            status: Some(status.as_u16()),
            message: truncate_preview(body.trim(), 500),
        });
    }

    let payload: BridgeHealthPayload = resp
        .json()
        .await
        .map_err(|e| LlmError::ParseError(format!("Invalid bridge /health JSON: {e}")))?;

    Ok((payload, elapsed_ms))
}

// ---------------------------------------------------------------------------
// 1. CLI Bridge Provider (agy, claude, codex, opencode, qwen, grok)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CliBridgeProvider {
    client: Client,
    cli: String,
    bridge_url: String,
    bridge_token: Option<String>,
    model: Option<String>,
    timeout_ms: u64,
}

impl CliBridgeProvider {
    pub fn new(
        client: Client,
        cli: impl Into<String>,
        bridge_url: impl Into<String>,
        bridge_token: Option<String>,
        model: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Self {
        Self {
            client,
            cli: cli.into(),
            bridge_url: bridge_url.into(),
            bridge_token,
            model,
            timeout_ms: timeout_ms.unwrap_or(DEFAULT_BRIDGE_TIMEOUT_MS),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeCompleteRequest<'a> {
    cli: &'a str,
    prompt: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_prompt: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    json_mode: bool,
    timeout_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeCompleteResponse {
    ok: bool,
    #[serde(default)]
    cli: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

#[async_trait]
impl LlmProvider for CliBridgeProvider {
    fn name(&self) -> &str {
        &self.cli
    }

    async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let url = format!("{}/complete", self.bridge_url.trim_end_matches('/'));
        let effective_model = request
            .model_override
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .or(self.model.as_deref());

        let payload = BridgeCompleteRequest {
            cli: &self.cli,
            prompt: &request.prompt,
            system_prompt: request
                .system_prompt
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
            model: effective_model,
            json_mode: request.json_mode,
            timeout_ms: self.timeout_ms,
        };

        let started = Instant::now();
        let mut req = self
            .client
            .post(&url)
            .timeout(Duration::from_millis(self.timeout_ms.saturating_add(5_000)))
            .json(&payload);

        if let Some(token) = self
            .bridge_token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            req = req.bearer_auth(token.trim());
        }

        let resp = req.send().await?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let elapsed_ms = started.elapsed().as_millis() as u64;

        let parsed: Option<BridgeCompleteResponse> = serde_json::from_str(&body_text).ok();

        if !status.is_success() {
            let msg = parsed
                .and_then(|p| p.error)
                .unwrap_or_else(|| truncate_preview(body_text.trim(), 500));
            return Err(LlmError::ProviderError {
                provider: self.cli.clone(),
                status: Some(status.as_u16()),
                message: msg,
            });
        }

        let bridge_resp = parsed.ok_or_else(|| {
            LlmError::ParseError(format!(
                "Invalid JSON from bridge /complete: {}",
                truncate_preview(body_text.trim(), 300)
            ))
        })?;

        if !bridge_resp.ok {
            return Err(LlmError::ProviderError {
                provider: self.cli.clone(),
                status: Some(status.as_u16()),
                message: bridge_resp
                    .error
                    .unwrap_or_else(|| "Bridge returned ok=false".to_string()),
            });
        }

        let text = bridge_resp.text.unwrap_or_default();
        let model = bridge_resp
            .model
            .or_else(|| effective_model.map(ToString::to_string))
            .unwrap_or_else(|| "cli-default".to_string());

        Ok(LlmResponse {
            text,
            provider: bridge_resp.cli.unwrap_or_else(|| self.cli.clone()),
            model,
            duration_ms: bridge_resp.duration_ms.unwrap_or(elapsed_ms),
            usage: None,
        })
    }
}

// ---------------------------------------------------------------------------
// 2. OpenAI-Compatible Provider (openai, openrouter, deepseek, ollama, custom_openai)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OpenAiCompatibleProvider {
    client: Client,
    provider_name: String,
    base_url: String,
    api_key: Option<String>,
    model: String,
    extra_headers: HashMap<String, String>,
    timeout_ms: u64,
}

impl OpenAiCompatibleProvider {
    pub fn new(
        client: Client,
        provider_name: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        extra_headers: Option<HashMap<String, String>>,
        timeout_ms: Option<u64>,
    ) -> Self {
        Self {
            client,
            provider_name: provider_name.into(),
            base_url: base_url.into(),
            api_key,
            model: model.into(),
            extra_headers: extra_headers.unwrap_or_default(),
            timeout_ms: timeout_ms.unwrap_or(DEFAULT_BRIDGE_TIMEOUT_MS),
        }
    }

    fn endpoint_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }
}

#[derive(Debug, Deserialize)]
struct OpenAiResponse {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChoice {
    message: OpenAiMessage,
}

#[derive(Debug, Deserialize)]
struct OpenAiMessage {
    #[serde(default)]
    content: Value,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    total_tokens: Option<u64>,
}

fn extract_openai_content(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatibleProvider {
    fn name(&self) -> &str {
        &self.provider_name
    }

    async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let url = self.endpoint_url();
        let model = request
            .model_override
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.model);

        let mut messages = Vec::new();
        if let Some(sys) = request
            .system_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            messages.push(json!({ "role": "system", "content": sys }));
        } else if request.json_mode {
            messages.push(json!({ "role": "system", "content": "Respond with valid JSON only." }));
        }
        messages.push(json!({ "role": "user", "content": request.prompt }));

        let mut body = json!({
            "model": model,
            "messages": messages,
        });

        if let Some(temp) = request.temperature {
            body["temperature"] = json!(temp);
        }
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        if request.json_mode {
            body["response_format"] = json!({ "type": "json_object" });
        }

        let started = Instant::now();
        let mut req = self
            .client
            .post(&url)
            .timeout(Duration::from_millis(self.timeout_ms))
            .json(&body);

        if let Some(key) = self.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
            req = req.bearer_auth(key.trim());
        }

        for (header_name, header_val) in &self.extra_headers {
            req = req.header(header_name, header_val);
        }

        let resp = req.send().await?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let elapsed_ms = started.elapsed().as_millis() as u64;

        if !status.is_success() {
            return Err(LlmError::ProviderError {
                provider: self.provider_name.clone(),
                status: Some(status.as_u16()),
                message: truncate_preview(body_text.trim(), 500),
            });
        }

        let parsed: OpenAiResponse = serde_json::from_str(&body_text).map_err(|e| {
            LlmError::ParseError(format!(
                "Invalid JSON from {} chat/completions: {e}",
                self.provider_name
            ))
        })?;

        let text = parsed
            .choices
            .first()
            .map(|c| extract_openai_content(&c.message.content))
            .ok_or_else(|| {
                LlmError::ParseError(format!("{} returned empty choices array", self.provider_name))
            })?;

        let usage = parsed.usage.map(|u| TokenUsage {
            input_tokens: u.prompt_tokens,
            output_tokens: u.completion_tokens,
            total_tokens: u.total_tokens,
        });

        Ok(LlmResponse {
            text,
            provider: self.provider_name.clone(),
            model: parsed.model.unwrap_or_else(|| model.to_string()),
            duration_ms: elapsed_ms,
            usage,
        })
    }
}

// ---------------------------------------------------------------------------
// 3. Anthropic Messages API Provider
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AnthropicProvider {
    client: Client,
    base_url: String,
    api_key: String,
    model: String,
    timeout_ms: u64,
}

impl AnthropicProvider {
    pub fn new(
        client: Client,
        api_key: impl Into<String>,
        model: impl Into<String>,
        base_url: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Self {
        Self {
            client,
            base_url: base_url
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ANTHROPIC_BASE_URL.to_string()),
            api_key: api_key.into(),
            model: model.into(),
            timeout_ms: timeout_ms.unwrap_or(DEFAULT_BRIDGE_TIMEOUT_MS),
        }
    }

    fn endpoint_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/v1/messages") {
            base.to_string()
        } else {
            format!("{base}/v1/messages")
        }
    }
}

#[derive(Debug, Deserialize)]
struct AnthropicResponse {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    content: Vec<AnthropicContentBlock>,
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

#[derive(Debug, Deserialize)]
struct AnthropicContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}

#[async_trait]
impl LlmProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let url = self.endpoint_url();
        let model = request
            .model_override
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.model);

        let mut system_parts = Vec::new();
        if let Some(sys) = request
            .system_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            system_parts.push(sys.to_string());
        }
        if request.json_mode {
            system_parts.push(
                "Respond with valid JSON only, without markdown fences or commentary.".to_string(),
            );
        }

        let mut body = json!({
            "model": model,
            "max_tokens": request.max_tokens.unwrap_or(2048),
            "messages": [
                { "role": "user", "content": request.prompt }
            ],
        });

        if !system_parts.is_empty() {
            body["system"] = json!(system_parts.join("\n\n"));
        }
        if let Some(temp) = request.temperature {
            body["temperature"] = json!(temp);
        }

        let started = Instant::now();
        let resp = self
            .client
            .post(&url)
            .timeout(Duration::from_millis(self.timeout_ms))
            .header("x-api-key", self.api_key.trim())
            .header("anthropic-version", ANTHROPIC_API_VERSION)
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let elapsed_ms = started.elapsed().as_millis() as u64;

        if !status.is_success() {
            return Err(LlmError::ProviderError {
                provider: "anthropic".to_string(),
                status: Some(status.as_u16()),
                message: truncate_preview(body_text.trim(), 500),
            });
        }

        let parsed: AnthropicResponse = serde_json::from_str(&body_text)
            .map_err(|e| LlmError::ParseError(format!("Invalid JSON from Anthropic API: {e}")))?;

        let text = parsed
            .content
            .into_iter()
            .filter(|b| b.kind == "text")
            .filter_map(|b| b.text)
            .collect::<Vec<_>>()
            .join("\n");

        let usage = parsed.usage.map(|u| {
            let total = match (u.input_tokens, u.output_tokens) {
                (Some(i), Some(o)) => Some(i + o),
                _ => None,
            };
            TokenUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                total_tokens: total,
            }
        });

        Ok(LlmResponse {
            text,
            provider: "anthropic".to_string(),
            model: parsed.model.unwrap_or_else(|| model.to_string()),
            duration_ms: elapsed_ms,
            usage,
        })
    }
}

// ---------------------------------------------------------------------------
// 4. Google Gemini API Provider
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GeminiProvider {
    client: Client,
    base_url: String,
    api_key: String,
    model: String,
    timeout_ms: u64,
}

impl GeminiProvider {
    pub fn new(
        client: Client,
        api_key: impl Into<String>,
        model: impl Into<String>,
        base_url: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Self {
        Self {
            client,
            base_url: base_url
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_GEMINI_BASE_URL.to_string()),
            api_key: api_key.into(),
            model: model.into(),
            timeout_ms: timeout_ms.unwrap_or(DEFAULT_BRIDGE_TIMEOUT_MS),
        }
    }

    fn endpoint_url(&self, model: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let normalized_model = model.trim_start_matches("models/");
        format!("{base}/v1beta/models/{normalized_model}:generateContent")
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    #[serde(default)]
    usage_metadata: Option<GeminiUsageMetadata>,
    #[serde(default)]
    model_version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GeminiCandidate {
    #[serde(default)]
    content: Option<GeminiContent>,
}

#[derive(Debug, Deserialize)]
struct GeminiContent {
    #[serde(default)]
    parts: Vec<GeminiPart>,
}

#[derive(Debug, Deserialize)]
struct GeminiPart {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsageMetadata {
    #[serde(default)]
    prompt_token_count: Option<u64>,
    #[serde(default)]
    candidates_token_count: Option<u64>,
    #[serde(default)]
    total_token_count: Option<u64>,
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    fn name(&self) -> &str {
        "gemini"
    }

    async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let model = request
            .model_override
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.model);
        let url = self.endpoint_url(model);

        let mut body = json!({
            "contents": [
                {
                    "role": "user",
                    "parts": [{ "text": request.prompt }]
                }
            ]
        });

        if let Some(sys) = request
            .system_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            body["systemInstruction"] = json!({
                "parts": [{ "text": sys }]
            });
        }

        let mut gen_cfg = serde_json::Map::new();
        if let Some(temp) = request.temperature {
            gen_cfg.insert("temperature".to_string(), json!(temp));
        }
        if let Some(max_tokens) = request.max_tokens {
            gen_cfg.insert("maxOutputTokens".to_string(), json!(max_tokens));
        }
        if request.json_mode {
            gen_cfg.insert(
                "responseMimeType".to_string(),
                json!("application/json"),
            );
        }
        if !gen_cfg.is_empty() {
            body["generationConfig"] = Value::Object(gen_cfg);
        }

        let started = Instant::now();
        let resp = self
            .client
            .post(&url)
            .timeout(Duration::from_millis(self.timeout_ms))
            .header("x-goog-api-key", self.api_key.trim())
            .json(&body)
            .send()
            .await?;

        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let elapsed_ms = started.elapsed().as_millis() as u64;

        if !status.is_success() {
            return Err(LlmError::ProviderError {
                provider: "gemini".to_string(),
                status: Some(status.as_u16()),
                message: truncate_preview(body_text.trim(), 500),
            });
        }

        let parsed: GeminiResponse = serde_json::from_str(&body_text)
            .map_err(|e| LlmError::ParseError(format!("Invalid JSON from Gemini API: {e}")))?;

        let text = parsed
            .candidates
            .into_iter()
            .next()
            .and_then(|c| c.content)
            .map(|c| {
                c.parts
                    .into_iter()
                    .filter_map(|p| p.text)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .ok_or_else(|| {
                LlmError::ParseError("Gemini returned empty candidates array".to_string())
            })?;

        let usage = parsed.usage_metadata.map(|u| TokenUsage {
            input_tokens: u.prompt_token_count,
            output_tokens: u.candidates_token_count,
            total_tokens: u.total_token_count,
        });

        Ok(LlmResponse {
            text,
            provider: "gemini".to_string(),
            model: parsed.model_version.unwrap_or_else(|| model.to_string()),
            duration_ms: elapsed_ms,
            usage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    async fn spawn_mock_server(router: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn cli_bridge_provider_sends_bearer_token_and_parses_response() {
        let router = Router::new()
            .route(
                "/health",
                get(|headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer bridge-secret")
                    );
                    Json(json!({
                        "status": "ok",
                        "defaultCli": "agy",
                        "availableClis": { "agy": true, "claude": false }
                    }))
                }),
            )
            .route(
                "/complete",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer bridge-secret")
                    );
                    assert_eq!(body["cli"], "agy");
                    assert_eq!(body["jsonMode"], true);
                    assert_eq!(body["systemPrompt"], "Be brief");
                    Json(json!({
                        "ok": true,
                        "cli": "agy",
                        "model": "gemini-2.5-pro",
                        "text": "{\"ok\":true}",
                        "durationMs": 42
                    }))
                }),
            );

        let base_url = spawn_mock_server(router).await;
        let client = Client::new();

        let (health, _) = check_bridge_health(&client, &base_url, Some("bridge-secret"))
            .await
            .unwrap();
        assert_eq!(health.status, "ok");
        assert_eq!(health.available_clis.get("agy"), Some(&true));

        let provider = CliBridgeProvider::new(
            client,
            "agy",
            base_url,
            Some("bridge-secret".to_string()),
            None,
            Some(5_000),
        );
        let req = LlmRequest::new("Return ok")
            .with_system_prompt("Be brief")
            .with_json_mode(true);
        let resp = provider.complete(&req).await.unwrap();
        assert_eq!(resp.provider, "agy");
        assert_eq!(resp.model, "gemini-2.5-pro");
        assert_eq!(resp.text, r#"{"ok":true}"#);
        assert_eq!(resp.duration_ms, 42);
    }

    #[tokio::test]
    async fn openai_compatible_provider_completes_and_extracts_usage() {
        let router = Router::new().route(
            "/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer sk-openai-test")
                );
                assert_eq!(body["model"], "gpt-4o-mini");
                assert_eq!(body["response_format"]["type"], "json_object");
                Json(json!({
                    "model": "gpt-4o-mini-2024-07-18",
                    "choices": [{
                        "message": { "role": "assistant", "content": "{\"ok\":true}" }
                    }],
                    "usage": {
                        "prompt_tokens": 10,
                        "completion_tokens": 5,
                        "total_tokens": 15
                    }
                }))
            }),
        );

        let base_url = format!("{}/v1", spawn_mock_server(router).await);
        let provider = OpenAiCompatibleProvider::new(
            Client::new(),
            "openai",
            base_url,
            Some("sk-openai-test".to_string()),
            "gpt-4o-mini",
            None,
            Some(5_000),
        );
        let resp = provider
            .complete(&LlmRequest::new("Ping").with_json_mode(true))
            .await
            .unwrap();
        assert_eq!(resp.provider, "openai");
        assert_eq!(resp.model, "gpt-4o-mini-2024-07-18");
        assert_eq!(resp.text, r#"{"ok":true}"#);
        assert_eq!(
            resp.usage,
            Some(TokenUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                total_tokens: Some(15),
            })
        );
    }

    #[tokio::test]
    async fn anthropic_provider_sends_required_headers_and_parses_blocks() {
        let router = Router::new().route(
            "/v1/messages",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some("sk-ant-test")
                );
                assert_eq!(
                    headers
                        .get("anthropic-version")
                        .and_then(|v| v.to_str().ok()),
                    Some("2023-06-01")
                );
                assert_eq!(body["model"], "claude-sonnet-4-20250514");
                assert_eq!(body["messages"][0]["role"], "user");
                Json(json!({
                    "model": "claude-sonnet-4-20250514",
                    "content": [
                        { "type": "text", "text": "{\"ok\": true}" }
                    ],
                    "usage": { "input_tokens": 20, "output_tokens": 8 }
                }))
            }),
        );

        let base_url = spawn_mock_server(router).await;
        let provider = AnthropicProvider::new(
            Client::new(),
            "sk-ant-test",
            "claude-sonnet-4-20250514",
            Some(base_url),
            Some(5_000),
        );
        let resp = provider
            .complete(&LlmRequest::new("Say ok").with_json_mode(true))
            .await
            .unwrap();
        assert_eq!(resp.provider, "anthropic");
        assert_eq!(resp.text, r#"{"ok": true}"#);
        assert_eq!(resp.usage.unwrap().total_tokens, Some(28));
    }

    #[tokio::test]
    async fn gemini_provider_calls_generate_content_and_parses_response() {
        let router = Router::new().route(
            "/v1beta/models/gemini-2.5-flash:generateContent",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                    Some("AIza-test-key")
                );
                assert_eq!(
                    body["generationConfig"]["responseMimeType"],
                    "application/json"
                );
                assert_eq!(
                    body["systemInstruction"]["parts"][0]["text"],
                    "System prompt"
                );
                Json(json!({
                    "modelVersion": "gemini-2.5-flash",
                    "candidates": [{
                        "content": {
                            "parts": [{ "text": "{\"ok\": true}" }]
                        }
                    }],
                    "usageMetadata": {
                        "promptTokenCount": 12,
                        "candidatesTokenCount": 4,
                        "totalTokenCount": 16
                    }
                }))
            }),
        );

        let base_url = spawn_mock_server(router).await;
        let provider = GeminiProvider::new(
            Client::new(),
            "AIza-test-key",
            "gemini-2.5-flash",
            Some(base_url),
            Some(5_000),
        );
        let req = LlmRequest::new("Check")
            .with_system_prompt("System prompt")
            .with_json_mode(true);
        let resp = provider.complete(&req).await.unwrap();
        assert_eq!(resp.provider, "gemini");
        assert_eq!(resp.model, "gemini-2.5-flash");
        assert_eq!(resp.text, r#"{"ok": true}"#);
        assert_eq!(resp.usage.unwrap().total_tokens, Some(16));
    }

    #[tokio::test]
    async fn provider_propagates_upstream_http_errors() {
        let router = Router::new().route(
            "/v1/messages",
            post(|| async { (StatusCode::UNAUTHORIZED, "invalid api key") }),
        );
        let base_url = spawn_mock_server(router).await;
        let provider = AnthropicProvider::new(
            Client::new(),
            "bad-key",
            "claude-sonnet-4-20250514",
            Some(base_url),
            Some(5_000),
        );
        let err = provider.complete(&LlmRequest::new("hi")).await.unwrap_err();
        match err {
            LlmError::ProviderError {
                provider,
                status,
                message,
            } => {
                assert_eq!(provider, "anthropic");
                assert_eq!(status, Some(401));
                assert!(message.contains("invalid api key"));
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
    }
}
