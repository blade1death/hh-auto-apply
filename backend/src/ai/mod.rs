pub mod providers;
pub mod router;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_PROVIDER: &str = "agy";

pub const CLI_PROVIDERS: &[&str] = &["agy", "claude", "codex", "opencode", "qwen", "grok"];

pub const SUPPORTED_PROVIDER_IDS: &[&str] = &[
    "agy",
    "claude",
    "codex",
    "opencode",
    "qwen",
    "grok",
    "openai",
    "openrouter",
    "deepseek",
    "anthropic",
    "gemini",
    "ollama",
    "custom_openai",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendTier {
    Economy,
    #[default]
    Standard,
    Premium,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmRequest {
    #[serde(default)]
    pub system_prompt: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub tier: SpendTier,
    #[serde(default)]
    pub json_mode: bool,
    #[serde(default)]
    pub provider_override: Option<String>,
    #[serde(default)]
    pub model_override: Option<String>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
}

impl LlmRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            system_prompt: None,
            prompt: prompt.into(),
            tier: SpendTier::Standard,
            json_mode: false,
            provider_override: None,
            model_override: None,
            temperature: None,
            max_tokens: None,
        }
    }

    pub fn with_system_prompt(mut self, system_prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(system_prompt.into());
        self
    }

    pub fn with_tier(mut self, tier: SpendTier) -> Self {
        self.tier = tier;
        self
    }

    pub fn with_json_mode(mut self, json_mode: bool) -> Self {
        self.json_mode = json_mode;
        self
    }

    pub fn with_provider_override(mut self, provider: impl Into<String>) -> Self {
        self.provider_override = Some(provider.into());
        self
    }

    pub fn with_model_override(mut self, model: impl Into<String>) -> Self {
        self.model_override = Some(model.into());
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmResponse {
    pub text: String,
    pub provider: String,
    pub model: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("Unsupported LLM provider: {0}")]
    InvalidProvider(String),

    #[error("Invalid LLM configuration: {0}")]
    InvalidConfig(String),

    #[error("Provider '{0}' is not configured: {1}")]
    NotConfigured(String, String),

    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Provider '{provider}' returned error (status {status:?}): {message}")]
    ProviderError {
        provider: String,
        status: Option<u16>,
        message: String,
    },

    #[error("Failed to parse LLM response: {0}")]
    ParseError(String),

    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),
}

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn name(&self) -> &str;
    async fn complete(&self, request: &LlmRequest) -> Result<LlmResponse, LlmError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderMetadata {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: &'static str,
    pub requires_api_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_base_url: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<&'static str>,
}

pub fn is_cli_provider(provider: &str) -> bool {
    CLI_PROVIDERS.contains(&provider)
}

pub fn is_supported_provider(provider: &str) -> bool {
    SUPPORTED_PROVIDER_IDS.contains(&provider)
}

pub fn supported_providers_metadata() -> Vec<ProviderMetadata> {
    vec![
        ProviderMetadata {
            id: "agy",
            label: "Antigravity CLI (agy)",
            kind: "cli_bridge",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
        ProviderMetadata {
            id: "claude",
            label: "Claude Code CLI (claude)",
            kind: "cli_bridge",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
        ProviderMetadata {
            id: "codex",
            label: "OpenAI Codex CLI (codex)",
            kind: "cli_bridge",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
        ProviderMetadata {
            id: "opencode",
            label: "OpenCode CLI (opencode)",
            kind: "cli_bridge",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
        ProviderMetadata {
            id: "qwen",
            label: "Qwen CLI (qwen)",
            kind: "cli_bridge",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
        ProviderMetadata {
            id: "grok",
            label: "Grok CLI (grok)",
            kind: "cli_bridge",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
        ProviderMetadata {
            id: "openai",
            label: "OpenAI API",
            kind: "openai_compatible",
            requires_api_key: true,
            default_base_url: Some("https://api.openai.com/v1"),
            default_model: Some("gpt-4o-mini"),
        },
        ProviderMetadata {
            id: "openrouter",
            label: "OpenRouter API",
            kind: "openai_compatible",
            requires_api_key: true,
            default_base_url: Some("https://openrouter.ai/api/v1"),
            default_model: Some("anthropic/claude-sonnet-4"),
        },
        ProviderMetadata {
            id: "deepseek",
            label: "DeepSeek API",
            kind: "openai_compatible",
            requires_api_key: true,
            default_base_url: Some("https://api.deepseek.com/v1"),
            default_model: Some("deepseek-chat"),
        },
        ProviderMetadata {
            id: "anthropic",
            label: "Anthropic Messages API",
            kind: "anthropic",
            requires_api_key: true,
            default_base_url: Some("https://api.anthropic.com"),
            default_model: Some("claude-sonnet-4-20250514"),
        },
        ProviderMetadata {
            id: "gemini",
            label: "Google Gemini API",
            kind: "gemini",
            requires_api_key: true,
            default_base_url: Some("https://generativelanguage.googleapis.com"),
            default_model: Some("gemini-2.5-flash"),
        },
        ProviderMetadata {
            id: "ollama",
            label: "Ollama (Local)",
            kind: "openai_compatible",
            requires_api_key: false,
            default_base_url: Some("http://host.docker.internal:11434/v1"),
            default_model: Some("llama3.2"),
        },
        ProviderMetadata {
            id: "custom_openai",
            label: "Custom OpenAI-Compatible API",
            kind: "openai_compatible",
            requires_api_key: false,
            default_base_url: None,
            default_model: None,
        },
    ]
}

/// Extract a JSON value from LLM output, stripping markdown code fences or surrounding prose.
pub fn extract_json_value(raw: &str) -> Result<serde_json::Value, LlmError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LlmError::ParseError("Empty response text".to_string()));
    }

    // 1. Direct parse
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return Ok(value);
    }

    // 2. Markdown code fence extraction (```json ... ``` or ``` ... ```)
    for block in extract_fenced_blocks(trimmed) {
        let candidate = block.trim();
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate) {
            return Ok(value);
        }
    }

    // 3. Fallback: scan for the first balanced JSON object or array
    if let Some(slice) = find_balanced_json_slice(trimmed) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(slice) {
            return Ok(value);
        }
    }

    Err(LlmError::ParseError(format!(
        "Could not extract valid JSON from response: {}",
        truncate_preview(trimmed, 200)
    )))
}

fn extract_fenced_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = text;

    while let Some(open_idx) = rest.find("```") {
        let after_ticks = &rest[open_idx + 3..];
        let content_start = match after_ticks.find('\n') {
            Some(nl) => nl + 1,
            None => break,
        };
        let content_rest = &after_ticks[content_start..];
        if let Some(close_idx) = content_rest.find("```") {
            blocks.push(&content_rest[..close_idx]);
            rest = &content_rest[close_idx + 3..];
        } else {
            blocks.push(content_rest);
            break;
        }
    }

    blocks
}

fn find_balanced_json_slice(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let start = bytes.iter().position(|&b| b == b'{' || b == b'[')?;
    let mut stack: Vec<u8> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }

        match b {
            b'"' => in_string = true,
            b'{' => stack.push(b'}'),
            b'[' => stack.push(b']'),
            b'}' | b']' => {
                if stack.last() == Some(&b) {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(&text[start..=start + offset]);
                    }
                } else {
                    return None;
                }
            }
            _ => {}
        }
    }

    None
}

pub(crate) fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut iter = text.chars();
    let preview: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_handles_plain_fenced_and_prose_wrapped_outputs() {
        // Plain JSON
        let v1 = extract_json_value(r#"{"ok": true, "score": 4.5}"#).unwrap();
        assert_eq!(v1["ok"], true);
        assert_eq!(v1["score"], 4.5);

        // Markdown ```json fence
        let fenced = "Here is the evaluation:\n```json\n{\"ok\": true, \"verdict\": \"apply\"}\n```\nDone!";
        let v2 = extract_json_value(fenced).unwrap();
        assert_eq!(v2["ok"], true);
        assert_eq!(v2["verdict"], "apply");

        // Generic ``` fence with array
        let arr_fenced = "```\n[1, 2, 3]\n```";
        let v3 = extract_json_value(arr_fenced).unwrap();
        assert_eq!(v3, serde_json::json!([1, 2, 3]));

        // Prose-wrapped JSON containing braces inside a string value
        let prose = "Sure! Result: {\"note\": \"braces { } inside string\", \"ok\": true} thanks.";
        let v4 = extract_json_value(prose).unwrap();
        assert_eq!(v4["ok"], true);
        assert_eq!(v4["note"], "braces { } inside string");

        // Invalid input returns ParseError
        assert!(extract_json_value("not json at all").is_err());
        assert!(extract_json_value("   ").is_err());
    }
}
