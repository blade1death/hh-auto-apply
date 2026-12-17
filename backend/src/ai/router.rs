use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use sqlx::types::Json as SqlxJson;
use tracing::warn;
use uuid::Uuid;

use crate::ai::providers::{
    AnthropicProvider, BridgeHealthPayload, CliBridgeProvider, GeminiProvider,
    OpenAiCompatibleProvider, check_bridge_health,
};
use crate::ai::{
    DEFAULT_PROVIDER, LlmError, LlmProvider, LlmRequest, LlmResponse, SpendTier,
    extract_json_value, is_cli_provider, is_supported_provider,
};
use crate::config::Config;

pub const DEFAULT_LLM_SETTINGS_ID: Uuid = Uuid::from_u128(1);
pub const MASKED_SECRET: &str = "***";

static SHARED_HTTP_CLIENT: OnceLock<Client> = OnceLock::new();

pub fn shared_http_client() -> Client {
    SHARED_HTTP_CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .pool_idle_timeout(Duration::from_secs(60))
                .user_agent(concat!("career-hub-backend/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("failed to build shared reqwest client")
        })
        .clone()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_headers: Option<HashMap<String, String>>,
}

impl ProviderConfig {
    pub fn masked(&self) -> Self {
        let masked_api_key = self
            .api_key
            .as_deref()
            .filter(|k| !k.trim().is_empty())
            .map(|_| MASKED_SECRET.to_string());

        let masked_headers = self.extra_headers.as_ref().map(|headers| {
            headers
                .iter()
                .map(|(k, v)| {
                    if is_sensitive_header_name(k) && !v.trim().is_empty() {
                        (k.clone(), MASKED_SECRET.to_string())
                    } else {
                        (k.clone(), v.clone())
                    }
                })
                .collect()
        });

        Self {
            enabled: self.enabled,
            api_key: masked_api_key,
            base_url: self.base_url.clone(),
            default_model: self.default_model.clone(),
            timeout_ms: self.timeout_ms,
            extra_headers: masked_headers,
        }
    }

    pub fn merge_preserving_secrets(existing: Option<&Self>, incoming: Self) -> Self {
        let api_key = match incoming.api_key {
            Some(ref k) if k.trim() == MASKED_SECRET => existing.and_then(|e| e.api_key.clone()),
            Some(ref k) if k.trim().is_empty() => None,
            Some(k) => Some(k.trim().to_string()),
            None => existing.and_then(|e| e.api_key.clone()),
        };

        let extra_headers = match incoming.extra_headers {
            Some(headers) => {
                let existing_headers = existing.and_then(|e| e.extra_headers.as_ref());
                let merged = headers
                    .into_iter()
                    .filter_map(|(k, v)| {
                        if v.trim() == MASKED_SECRET {
                            existing_headers
                                .and_then(|eh| eh.get(&k))
                                .cloned()
                                .map(|orig| (k, orig))
                        } else if v.trim().is_empty() {
                            None
                        } else {
                            Some((k, v))
                        }
                    })
                    .collect();
                Some(merged)
            }
            None => existing.and_then(|e| e.extra_headers.clone()),
        };

        let base_url = incoming
            .base_url
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty());

        let default_model = incoming
            .default_model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());

        Self {
            enabled: incoming.enabled,
            api_key,
            base_url,
            default_model,
            timeout_ms: incoming.timeout_ms,
            extra_headers,
        }
    }
}

fn is_sensitive_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("key")
        || lower.contains("token")
        || lower.contains("secret")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmSettings {
    pub id: Uuid,
    pub default_provider: String,
    pub bridge_url: String,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub tier_models: BTreeMap<String, String>,
    pub updated_at: DateTime<Utc>,
}

impl LlmSettings {
    pub fn default_with_bridge_url(bridge_url: &str) -> Self {
        let mut providers = BTreeMap::new();
        providers.insert(
            DEFAULT_PROVIDER.to_string(),
            ProviderConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let mut tier_models = BTreeMap::new();
        tier_models.insert("triage".to_string(), "flash".to_string());
        tier_models.insert("evaluate".to_string(), "pro".to_string());
        tier_models.insert("materials".to_string(), "pro".to_string());

        Self {
            id: DEFAULT_LLM_SETTINGS_ID,
            default_provider: DEFAULT_PROVIDER.to_string(),
            bridge_url: bridge_url.to_string(),
            providers,
            tier_models,
            updated_at: Utc::now(),
        }
    }

    pub fn masked(&self) -> Self {
        let providers = self
            .providers
            .iter()
            .map(|(name, cfg)| (name.clone(), cfg.masked()))
            .collect();

        Self {
            id: self.id,
            default_provider: self.default_provider.clone(),
            bridge_url: self.bridge_url.clone(),
            providers,
            tier_models: self.tier_models.clone(),
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateLlmSettingsRequest {
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub bridge_url: Option<String>,
    #[serde(default)]
    pub providers: Option<BTreeMap<String, ProviderConfig>>,
    #[serde(default)]
    pub tier_models: Option<BTreeMap<String, String>>,
}

#[derive(Debug, sqlx::FromRow)]
struct LlmSettingsRow {
    id: Uuid,
    default_provider: String,
    bridge_url: String,
    providers_json: SqlxJson<BTreeMap<String, ProviderConfig>>,
    tier_models_json: SqlxJson<BTreeMap<String, String>>,
    updated_at: DateTime<Utc>,
}

impl From<LlmSettingsRow> for LlmSettings {
    fn from(row: LlmSettingsRow) -> Self {
        Self {
            id: row.id,
            default_provider: row.default_provider,
            bridge_url: row.bridge_url,
            providers: row.providers_json.0,
            tier_models: row.tier_models_json.0,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmRouter {
    db: PgPool,
    http: Client,
    default_bridge_url: String,
    bridge_token: Option<String>,
}

impl LlmRouter {
    pub fn new(db: PgPool, config: &Config) -> Self {
        Self {
            db,
            http: shared_http_client(),
            default_bridge_url: config.agy_bridge_url.clone(),
            bridge_token: config.agy_bridge_token.clone(),
        }
    }

    pub fn with_client(
        db: PgPool,
        http: Client,
        default_bridge_url: impl Into<String>,
        bridge_token: Option<String>,
    ) -> Self {
        Self {
            db,
            http,
            default_bridge_url: default_bridge_url.into(),
            bridge_token,
        }
    }

    pub fn bridge_token_configured(&self) -> bool {
        self.bridge_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    }

    pub async fn load_settings(&self) -> Result<LlmSettings, LlmError> {
        let row: Option<LlmSettingsRow> = sqlx::query_as(
            r#"
            SELECT id, default_provider, bridge_url, providers_json, tier_models_json, updated_at
            FROM llm_settings
            ORDER BY (id = $1) DESC, updated_at DESC
            LIMIT 1
            "#,
        )
        .bind(DEFAULT_LLM_SETTINGS_ID)
        .fetch_optional(&self.db)
        .await?;

        Ok(match row {
            Some(row) => {
                let mut settings = LlmSettings::from(row);
                if settings.default_provider.trim().is_empty() {
                    settings.default_provider = DEFAULT_PROVIDER.to_string();
                }
                if settings.bridge_url.trim().is_empty() {
                    settings.bridge_url = self.default_bridge_url.clone();
                }
                settings
            }
            None => LlmSettings::default_with_bridge_url(&self.default_bridge_url),
        })
    }

    pub async fn load_settings_or_default(&self) -> LlmSettings {
        match self.load_settings().await {
            Ok(settings) => settings,
            Err(err) => {
                warn!(error = %err, "Falling back to default LLM settings");
                LlmSettings::default_with_bridge_url(&self.default_bridge_url)
            }
        }
    }

    pub async fn save_settings(
        &self,
        update: UpdateLlmSettingsRequest,
    ) -> Result<LlmSettings, LlmError> {
        let current = self.load_settings().await?;
        let merged = merge_settings(&current, update)?;

        let row: LlmSettingsRow = sqlx::query_as(
            r#"
            INSERT INTO llm_settings (id, default_provider, bridge_url, providers_json, tier_models_json)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (id) DO UPDATE SET
                default_provider = EXCLUDED.default_provider,
                bridge_url = EXCLUDED.bridge_url,
                providers_json = EXCLUDED.providers_json,
                tier_models_json = EXCLUDED.tier_models_json
            RETURNING id, default_provider, bridge_url, providers_json, tier_models_json, updated_at
            "#,
        )
        .bind(merged.id)
        .bind(&merged.default_provider)
        .bind(&merged.bridge_url)
        .bind(SqlxJson(&merged.providers))
        .bind(SqlxJson(&merged.tier_models))
        .fetch_one(&self.db)
        .await?;

        Ok(LlmSettings::from(row))
    }

    pub fn build_provider(
        &self,
        settings: &LlmSettings,
        provider_name: &str,
        tier: SpendTier,
        model_override: Option<&str>,
    ) -> Result<Box<dyn LlmProvider>, LlmError> {
        if !is_supported_provider(provider_name) {
            return Err(LlmError::InvalidProvider(provider_name.to_string()));
        }

        let cfg = settings.providers.get(provider_name);

        if is_cli_provider(provider_name) {
            let bridge_url = cfg
                .and_then(|c| c.base_url.as_deref())
                .filter(|u| !u.trim().is_empty())
                .unwrap_or(&settings.bridge_url);
            let model = resolve_cli_model(cfg, &settings.tier_models, tier, model_override);
            return Ok(Box::new(CliBridgeProvider::new(
                self.http.clone(),
                provider_name,
                bridge_url,
                self.bridge_token.clone(),
                model,
                cfg.and_then(|c| c.timeout_ms),
            )));
        }

        match provider_name {
            "openai" | "openrouter" | "deepseek" | "ollama" | "custom_openai" => {
                let default_base = match provider_name {
                    "openai" => Some("https://api.openai.com/v1"),
                    "openrouter" => Some("https://openrouter.ai/api/v1"),
                    "deepseek" => Some("https://api.deepseek.com/v1"),
                    "ollama" => Some("http://host.docker.internal:11434/v1"),
                    _ => None,
                };
                let base_url = cfg
                    .and_then(|c| c.base_url.as_deref())
                    .filter(|u| !u.trim().is_empty())
                    .or(default_base)
                    .ok_or_else(|| {
                        LlmError::NotConfigured(
                            provider_name.to_string(),
                            "base_url is required for custom_openai".to_string(),
                        )
                    })?;

                let requires_key = matches!(provider_name, "openai" | "openrouter" | "deepseek");
                let api_key = cfg
                    .and_then(|c| c.api_key.as_deref())
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(ToString::to_string);

                if requires_key && api_key.is_none() {
                    return Err(LlmError::NotConfigured(
                        provider_name.to_string(),
                        "api_key is missing".to_string(),
                    ));
                }

                let model =
                    resolve_api_model(provider_name, cfg, &settings.tier_models, tier, model_override);

                Ok(Box::new(OpenAiCompatibleProvider::new(
                    self.http.clone(),
                    provider_name,
                    base_url,
                    api_key,
                    model,
                    cfg.and_then(|c| c.extra_headers.clone()),
                    cfg.and_then(|c| c.timeout_ms),
                )))
            }

            "anthropic" => {
                let api_key = cfg
                    .and_then(|c| c.api_key.as_deref())
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| {
                        LlmError::NotConfigured(
                            "anthropic".to_string(),
                            "api_key is missing".to_string(),
                        )
                    })?;
                let model =
                    resolve_api_model("anthropic", cfg, &settings.tier_models, tier, model_override);
                Ok(Box::new(AnthropicProvider::new(
                    self.http.clone(),
                    api_key,
                    model,
                    cfg.and_then(|c| c.base_url.clone()),
                    cfg.and_then(|c| c.timeout_ms),
                )))
            }

            "gemini" => {
                let api_key = cfg
                    .and_then(|c| c.api_key.as_deref())
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| {
                        LlmError::NotConfigured(
                            "gemini".to_string(),
                            "api_key is missing".to_string(),
                        )
                    })?;
                let model =
                    resolve_api_model("gemini", cfg, &settings.tier_models, tier, model_override);
                Ok(Box::new(GeminiProvider::new(
                    self.http.clone(),
                    api_key,
                    model,
                    cfg.and_then(|c| c.base_url.clone()),
                    cfg.and_then(|c| c.timeout_ms),
                )))
            }

            other => Err(LlmError::InvalidProvider(other.to_string())),
        }
    }

    pub async fn complete_with_settings(
        &self,
        settings: &LlmSettings,
        request: &LlmRequest,
    ) -> Result<LlmResponse, LlmError> {
        let provider_name = request
            .provider_override
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or(&settings.default_provider);

        let provider = self.build_provider(
            settings,
            provider_name,
            request.tier,
            request.model_override.as_deref(),
        )?;

        provider.complete(request).await
    }

    pub async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let settings = self.load_settings().await?;
        self.complete_with_settings(&settings, request).await
    }

    pub async fn complete_json(
        &self,
        request: &LlmRequest,
    ) -> Result<(serde_json::Value, LlmResponse), LlmError> {
        let mut req = request.clone();
        req.json_mode = true;
        let response = self.complete(&req).await?;
        let parsed = extract_json_value(&response.text)?;
        Ok((parsed, response))
    }

    pub async fn bridge_health(&self) -> Result<(String, BridgeHealthPayload, u64), LlmError> {
        let settings = self.load_settings_or_default().await;
        let bridge_url = settings.bridge_url;
        let (payload, latency_ms) =
            check_bridge_health(&self.http, &bridge_url, self.bridge_token.as_deref()).await?;
        Ok((bridge_url, payload, latency_ms))
    }
}

pub fn merge_settings(
    current: &LlmSettings,
    update: UpdateLlmSettingsRequest,
) -> Result<LlmSettings, LlmError> {
    let default_provider = match update.default_provider {
        Some(raw) => {
            let trimmed = raw.trim().to_string();
            if !is_supported_provider(&trimmed) {
                return Err(LlmError::InvalidProvider(trimmed));
            }
            trimmed
        }
        None => current.default_provider.clone(),
    };

    let bridge_url = match update.bridge_url {
        Some(raw) => {
            let trimmed = raw.trim().to_string();
            validate_http_url(&trimmed, "bridge_url")?;
            trimmed
        }
        None => current.bridge_url.clone(),
    };

    let mut providers = current.providers.clone();
    if let Some(incoming_providers) = update.providers {
        for (name, cfg) in incoming_providers {
            if !is_supported_provider(&name) {
                return Err(LlmError::InvalidProvider(name));
            }
            if let Some(url) = cfg.base_url.as_deref().filter(|u| !u.trim().is_empty()) {
                validate_http_url(url.trim(), &format!("providers.{name}.base_url"))?;
            }
            let merged_cfg = ProviderConfig::merge_preserving_secrets(providers.get(&name), cfg);
            providers.insert(name, merged_cfg);
        }
    }

    let tier_models = update
        .tier_models
        .unwrap_or_else(|| current.tier_models.clone());

    Ok(LlmSettings {
        id: current.id,
        default_provider,
        bridge_url,
        providers,
        tier_models,
        updated_at: Utc::now(),
    })
}

fn validate_http_url(url: &str, field: &str) -> Result<(), LlmError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| LlmError::InvalidConfig(format!("Invalid URL for {field}: {e}")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(LlmError::InvalidConfig(format!(
            "Unsupported URL scheme '{other}' for {field} (expected http or https)"
        ))),
    }
}

fn lookup_tier_hint<'a>(
    tier_models: &'a BTreeMap<String, String>,
    tier: SpendTier,
) -> Option<&'a str> {
    let keys: &[&str] = match tier {
        SpendTier::Economy => &["economy", "triage"],
        SpendTier::Standard => &["standard", "evaluate"],
        SpendTier::Premium => &["premium", "materials"],
    };
    for key in keys {
        if let Some(val) = tier_models.get(*key).map(String::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn is_abstract_tier_alias(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "flash" | "pro" | "economy" | "standard" | "premium" | "default"
    )
}

fn resolve_cli_model(
    cfg: Option<&ProviderConfig>,
    tier_models: &BTreeMap<String, String>,
    tier: SpendTier,
    model_override: Option<&str>,
) -> Option<String> {
    if let Some(m) = model_override.map(str::trim).filter(|m| !m.is_empty()) {
        return Some(m.to_string());
    }
    if let Some(m) = cfg
        .and_then(|c| c.default_model.as_deref())
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        return Some(m.to_string());
    }
    lookup_tier_hint(tier_models, tier)
        .filter(|hint| !is_abstract_tier_alias(hint))
        .map(ToString::to_string)
}

fn resolve_api_model(
    provider: &str,
    cfg: Option<&ProviderConfig>,
    tier_models: &BTreeMap<String, String>,
    tier: SpendTier,
    model_override: Option<&str>,
) -> String {
    if let Some(m) = model_override.map(str::trim).filter(|m| !m.is_empty()) {
        return m.to_string();
    }
    if let Some(m) = cfg
        .and_then(|c| c.default_model.as_deref())
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        return m.to_string();
    }
    if let Some(hint) = lookup_tier_hint(tier_models, tier) {
        if !is_abstract_tier_alias(hint) {
            return hint.to_string();
        }
        if provider == "gemini" {
            return match hint.to_ascii_lowercase().as_str() {
                "flash" | "economy" => "gemini-2.5-flash".to_string(),
                _ => "gemini-2.5-pro".to_string(),
            };
        }
    }

    match (provider, tier) {
        ("openai", SpendTier::Economy) => "gpt-4o-mini".to_string(),
        ("openai", _) => "gpt-4o".to_string(),
        ("openrouter", SpendTier::Economy) => "openai/gpt-4o-mini".to_string(),
        ("openrouter", _) => "anthropic/claude-sonnet-4".to_string(),
        ("deepseek", SpendTier::Premium) => "deepseek-reasoner".to_string(),
        ("deepseek", _) => "deepseek-chat".to_string(),
        ("anthropic", SpendTier::Economy) => "claude-3-5-haiku-latest".to_string(),
        ("anthropic", _) => "claude-sonnet-4-20250514".to_string(),
        ("gemini", SpendTier::Economy) => "gemini-2.5-flash".to_string(),
        ("gemini", _) => "gemini-2.5-pro".to_string(),
        ("ollama", _) => "llama3.2".to_string(),
        _ => "gpt-4o-mini".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::{Value, json};
    use sqlx::postgres::PgPoolOptions;
    use tokio::net::TcpListener;

    fn lazy_router() -> LlmRouter {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://career:career@127.0.0.1:1/career_hub")
            .unwrap();
        LlmRouter::with_client(
            pool,
            Client::new(),
            "http://127.0.0.1:8099",
            Some("test-token".to_string()),
        )
    }

    #[test]
    fn default_settings_id_matches_migration_seed() {
        assert_eq!(
            DEFAULT_LLM_SETTINGS_ID.to_string(),
            "00000000-0000-0000-0000-000000000001"
        );
    }

    #[test]
    fn api_keys_are_masked_on_read_and_preserved_on_put_placeholder() {
        let mut settings = LlmSettings::default_with_bridge_url("http://127.0.0.1:8099");
        settings.providers.insert(
            "openai".to_string(),
            ProviderConfig {
                enabled: true,
                api_key: Some("sk-live-secret-999".to_string()),
                base_url: None,
                default_model: Some("gpt-4o-mini".to_string()),
                timeout_ms: None,
                extra_headers: Some(HashMap::from([
                    ("X-Custom".to_string(), "public".to_string()),
                    ("X-Api-Key".to_string(), "hdr-secret".to_string()),
                ])),
            },
        );

        // Masking must hide raw secrets
        let masked = settings.masked();
        let openai_masked = masked.providers.get("openai").unwrap();
        assert_eq!(openai_masked.api_key.as_deref(), Some(MASKED_SECRET));
        let masked_hdrs = openai_masked.extra_headers.as_ref().unwrap();
        assert_eq!(masked_hdrs.get("X-Custom").map(String::as_str), Some("public"));
        assert_eq!(
            masked_hdrs.get("X-Api-Key").map(String::as_str),
            Some(MASKED_SECRET)
        );

        // Sending back masked placeholder "***" must preserve the original secret
        let updated = merge_settings(
            &settings,
            UpdateLlmSettingsRequest {
                default_provider: Some("openai".to_string()),
                providers: Some(masked.providers.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.default_provider, "openai");
        let openai_after = updated.providers.get("openai").unwrap();
        assert_eq!(
            openai_after.api_key.as_deref(),
            Some("sk-live-secret-999")
        );
        assert_eq!(
            openai_after
                .extra_headers
                .as_ref()
                .unwrap()
                .get("X-Api-Key")
                .map(String::as_str),
            Some("hdr-secret")
        );

        // Sending empty string explicitly clears the API key
        let mut clear_map = BTreeMap::new();
        clear_map.insert(
            "openai".to_string(),
            ProviderConfig {
                enabled: false,
                api_key: Some(String::new()),
                ..Default::default()
            },
        );
        let cleared = merge_settings(
            &updated,
            UpdateLlmSettingsRequest {
                providers: Some(clear_map),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(cleared.providers.get("openai").unwrap().api_key.is_none());
    }

    #[test]
    fn merge_settings_rejects_unknown_provider_and_bad_url() {
        let base = LlmSettings::default_with_bridge_url("http://127.0.0.1:8099");

        let bad_provider = merge_settings(
            &base,
            UpdateLlmSettingsRequest {
                default_provider: Some("unknown_llm".to_string()),
                ..Default::default()
            },
        );
        assert!(matches!(bad_provider, Err(LlmError::InvalidProvider(_))));

        let bad_url = merge_settings(
            &base,
            UpdateLlmSettingsRequest {
                bridge_url: Some("ftp://bad-scheme".to_string()),
                ..Default::default()
            },
        );
        assert!(matches!(bad_url, Err(LlmError::InvalidConfig(_))));
    }

    #[tokio::test]
    async fn router_dispatches_to_cli_bridge_by_default() {
        let mock = Router::new().route(
            "/complete",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["cli"], "agy");
                Json(json!({
                    "ok": true,
                    "cli": "agy",
                    "text": "```json\n{\"ok\": true}\n```",
                    "durationMs": 7
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });

        let router = lazy_router();
        let settings = LlmSettings::default_with_bridge_url(&format!("http://{addr}"));
        let resp = router
            .complete_with_settings(&settings, &LlmRequest::new("test").with_json_mode(true))
            .await
            .unwrap();
        assert_eq!(resp.provider, "agy");
        let parsed = extract_json_value(&resp.text).unwrap();
        assert_eq!(parsed["ok"], true);
    }
}
