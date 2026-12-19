//! Multi-provider endpoint resolution, capability detection, and mid-session model switching.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config_cmd::read_providers_document;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    OpenAiCompatible,
    OpenAi,
    Ollama,
    Anthropic,
    Gemini,
    Vllm,
    LlamaCpp,
}

impl ProviderKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "anthropic" => Self::Anthropic,
            "gemini" | "google" => Self::Gemini,
            "ollama" => Self::Ollama,
            "vllm" => Self::Vllm,
            "llamacpp" | "llama.cpp" => Self::LlamaCpp,
            "openai" => Self::OpenAi,
            _ => Self::OpenAiCompatible,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai-compatible",
            Self::OpenAi => "openai",
            Self::Ollama => "ollama",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Vllm => "vllm",
            Self::LlamaCpp => "llamacpp",
        }
    }

    pub fn default_base_url(&self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::OpenAi => "https://api.openai.com",
            Self::Ollama => "http://127.0.0.1:11434",
            Self::Vllm => "http://127.0.0.1:8000",
            Self::LlamaCpp => "http://127.0.0.1:8080",
            Self::OpenAiCompatible => "http://127.0.0.1:11434",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub context_window: usize,
    pub max_output_tokens: usize,
    pub supports_tools: bool,
    pub supports_streaming: bool,
    pub supports_vision: bool,
    pub supports_reasoning: bool,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            context_window: 32_768,
            max_output_tokens: 4_096,
            supports_tools: true,
            supports_streaming: true,
            supports_vision: false,
            supports_reasoning: false,
        }
    }
}

/// Detect model capabilities from explicit endpoint/model config or well-known model prefixes.
pub fn detect_capabilities(
    kind: ProviderKind,
    model: &str,
    endpoint_meta: Option<&Value>,
) -> ModelCapabilities {
    let m = model.trim().to_ascii_lowercase();
    let mut caps = match kind {
        ProviderKind::Anthropic => ModelCapabilities {
            context_window: 200_000,
            max_output_tokens: 8_192,
            supports_tools: true,
            supports_streaming: true,
            supports_vision: true,
            supports_reasoning: m.contains("claude-3-7")
                || m.contains("claude-4")
                || m.contains("sonnet-4")
                || m.contains("opus-4"),
        },
        ProviderKind::Gemini => ModelCapabilities {
            context_window: 1_000_000,
            max_output_tokens: 8_192,
            supports_tools: true,
            supports_streaming: true,
            supports_vision: true,
            supports_reasoning: m.contains("2.5") || m.contains("thinking") || m.contains("3"),
        },
        ProviderKind::OpenAi => ModelCapabilities {
            context_window: if m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4") || m.contains("gpt-4.1") {
                200_000
            } else {
                128_000
            },
            max_output_tokens: 16_384,
            supports_tools: true,
            supports_streaming: true,
            supports_vision: m.contains("4o") || m.contains("4.1") || m.contains("gpt-5"),
            supports_reasoning: m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4"),
        },
        _ => {
            let context_window = if m.contains("128k") || m.contains("qwen2.5") || m.contains("qwen3") {
                128_000
            } else if m.contains("llama3.1") || m.contains("llama3.2") || m.contains("llama3.3") || m.contains("mistral") {
                128_000
            } else if m.contains("deepseek") {
                65_536
            } else {
                32_768
            };
            ModelCapabilities {
                context_window,
                max_output_tokens: 4_096,
                supports_tools: !m.contains("embed"),
                supports_streaming: true,
                supports_vision: m.contains("vision") || m.contains("vl") || m.contains("4o"),
                supports_reasoning: m.contains("r1") || m.contains("qwq") || m.contains("thinking"),
            }
        }
    };

    if let Some(meta) = endpoint_meta {
        if let Some(cw) = meta.get("contextWindow").and_then(|v| v.as_u64()) {
            caps.context_window = cw as usize;
        }
        if let Some(mo) = meta.get("maxOutputTokens").and_then(|v| v.as_u64()) {
            caps.max_output_tokens = mo as usize;
        }
        if let Some(v) = meta.get("supportsTools").and_then(|v| v.as_bool()) {
            caps.supports_tools = v;
        }
        if let Some(v) = meta.get("supportsStreaming").and_then(|v| v.as_bool()) {
            caps.supports_streaming = v;
        }
        if let Some(v) = meta.get("supportsVision").and_then(|v| v.as_bool()) {
            caps.supports_vision = v;
        }
        if let Some(v) = meta.get("supportsReasoning").and_then(|v| v.as_bool()) {
            caps.supports_reasoning = v;
        }
        if let Some(models) = meta.get("models").and_then(|v| v.as_array()) {
            if let Some(entry) = models
                .iter()
                .find(|e| e.get("id").and_then(|s| s.as_str()) == Some(model))
            {
                if let Some(cw) = entry.get("contextWindow").and_then(|v| v.as_u64()) {
                    caps.context_window = cw as usize;
                }
                if let Some(v) = entry.get("supportsTools").and_then(|v| v.as_bool()) {
                    caps.supports_tools = v;
                }
                if let Some(v) = entry.get("supportsVision").and_then(|v| v.as_bool()) {
                    caps.supports_vision = v;
                }
                if let Some(v) = entry.get("supportsReasoning").and_then(|v| v.as_bool()) {
                    caps.supports_reasoning = v;
                }
            }
        }
    }

    caps
}

#[derive(Debug, Clone)]
pub struct LlmEndpoint {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub capabilities: ModelCapabilities,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConfiguredModel {
    pub endpoint_id: String,
    pub endpoint_name: String,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub is_default: bool,
    pub capabilities: ModelCapabilities,
}

fn resolve_credential(ep: &Value, kind: ProviderKind) -> Option<String> {
    if let Ok(key) = std::env::var("CHAMP_API_KEY") {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(cred) = ep.get("credential") {
        if let Some(s) = cred.as_str() {
            if let Some(var) = s.strip_prefix("env:") {
                if let Ok(v) = std::env::var(var.trim()) {
                    if !v.trim().is_empty() {
                        return Some(v);
                    }
                }
            } else if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        } else if let Some(obj) = cred.as_object() {
            let kind_str = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if kind_str == "env" {
                if let Some(var) = obj
                    .get("envVar")
                    .or_else(|| obj.get("name"))
                    .and_then(|v| v.as_str())
                {
                    if let Ok(v) = std::env::var(var) {
                        if !v.trim().is_empty() {
                            return Some(v);
                        }
                    }
                }
            } else if let Some(val) = obj
                .get("value")
                .or_else(|| obj.get("apiKey"))
                .and_then(|v| v.as_str())
            {
                if !val.trim().is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    let env_fallback = match kind {
        ProviderKind::Anthropic => std::env::var("ANTHROPIC_API_KEY").ok(),
        ProviderKind::Gemini => std::env::var("GEMINI_API_KEY")
            .ok()
            .or_else(|| std::env::var("GOOGLE_API_KEY").ok()),
        ProviderKind::OpenAi => std::env::var("OPENAI_API_KEY").ok(),
        _ => None,
    };
    env_fallback.filter(|s| !s.trim().is_empty())
}

pub fn resolve_endpoint_with_overrides(
    provider_override: Option<&str>,
    model_override: Option<&str>,
    base_url_override: Option<&str>,
    api_key_override: Option<&str>,
) -> Result<LlmEndpoint, String> {
    let env_url = std::env::var("CHAMP_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let env_model = std::env::var("CHAMP_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let env_provider = std::env::var("CHAMP_PROVIDER")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let eff_provider_override = provider_override.or(env_provider.as_deref());
    let eff_base_override = base_url_override.or(env_url.as_deref());
    let eff_model_override = model_override.or(env_model.as_deref());

    // Fast path when explicit base URL + model are supplied without needing registry.
    if let (Some(url), Some(model)) = (eff_base_override, eff_model_override) {
        let kind = eff_provider_override
            .map(ProviderKind::parse)
            .unwrap_or(ProviderKind::OpenAiCompatible);
        let api_key = api_key_override
            .map(|s| s.to_string())
            .or_else(|| resolve_credential(&Value::Null, kind));
        let capabilities = detect_capabilities(kind, model, None);
        return Ok(LlmEndpoint {
            id: "override".into(),
            name: kind.as_str().into(),
            kind,
            base_url: url.to_string(),
            model: model.to_string(),
            api_key,
            capabilities,
        });
    }

    let reg = read_providers_document().unwrap_or_else(|_| serde_json::json!({}));
    let endpoints = reg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let default_ep_id = reg
        .get("assignments")
        .and_then(|a| a.get("default"))
        .and_then(|d| d.get("endpointId"))
        .and_then(|id| id.as_str());

    let matched = if let Some(prov) = eff_provider_override {
        let p_low = prov.trim().to_ascii_lowercase();
        endpoints.iter().find(|e| {
            e.get("id").and_then(|v| v.as_str()) == Some(prov)
                || e.get("name")
                    .and_then(|v| v.as_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(&p_low))
                || e.get("provider")
                    .and_then(|v| v.as_str())
                    .is_some_and(|p| p.eq_ignore_ascii_case(&p_low))
        })
    } else if let Some(def_id) = default_ep_id {
        endpoints
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(def_id))
            .or_else(|| endpoints.first())
    } else {
        endpoints.first()
    };

    if let Some(ep) = matched {
        let id = ep
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("default")
            .to_string();
        let name = ep
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let kind = ep
            .get("provider")
            .and_then(|v| v.as_str())
            .or(eff_provider_override)
            .map(ProviderKind::parse)
            .unwrap_or(ProviderKind::OpenAiCompatible);
        let base_url = eff_base_override
            .map(|s| s.to_string())
            .or_else(|| {
                ep.get("baseUrl")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| kind.default_base_url().to_string());
        let default_model = reg
            .get("assignments")
            .and_then(|a| a.get("default"))
            .and_then(|d| d.get("model"))
            .and_then(|m| m.as_str())
            .or_else(|| {
                ep.get("models")
                    .and_then(|m| m.as_array())
                    .and_then(|a| a.first())
                    .and_then(|first| {
                        first
                            .get("id")
                            .and_then(|s| s.as_str())
                            .or_else(|| first.as_str())
                    })
            })
            .unwrap_or("llama3.2");
        let model = eff_model_override.unwrap_or(default_model).to_string();
        let api_key = api_key_override
            .map(|s| s.to_string())
            .or_else(|| resolve_credential(ep, kind));
        let capabilities = detect_capabilities(kind, &model, Some(ep));
        return Ok(LlmEndpoint {
            id,
            name,
            kind,
            base_url,
            model,
            api_key,
            capabilities,
        });
    }

    // If user specified --provider (e.g. anthropic, gemini, openai) without registry entry.
    if let Some(prov) = eff_provider_override {
        let kind = ProviderKind::parse(prov);
        let model = eff_model_override
            .unwrap_or(match kind {
                ProviderKind::Anthropic => "claude-3-7-sonnet-latest",
                ProviderKind::Gemini => "gemini-2.5-pro",
                ProviderKind::OpenAi => "gpt-4o",
                _ => "llama3.2",
            })
            .to_string();
        let base_url = eff_base_override
            .unwrap_or_else(|| kind.default_base_url())
            .to_string();
        let api_key = api_key_override
            .map(|s| s.to_string())
            .or_else(|| resolve_credential(&Value::Null, kind));
        let capabilities = detect_capabilities(kind, &model, None);
        return Ok(LlmEndpoint {
            id: kind.as_str().into(),
            name: kind.as_str().into(),
            kind,
            base_url,
            model,
            api_key,
            capabilities,
        });
    }

    Err("no default endpoint; run `champ setup` or set CHAMP_BASE_URL + CHAMP_MODEL".into())
}

pub fn resolve_endpoint() -> Result<LlmEndpoint, String> {
    resolve_endpoint_with_overrides(None, None, None, None)
}

/// Enumerate configured endpoints and models from `~/.champ/providers.json`.
pub fn list_configured_models() -> Vec<ConfiguredModel> {
    let Ok(reg) = read_providers_document() else {
        return Vec::new();
    };
    let default_ep_id = reg
        .get("assignments")
        .and_then(|a| a.get("default"))
        .and_then(|d| d.get("endpointId"))
        .and_then(|id| id.as_str())
        .unwrap_or("");
    let default_model = reg
        .get("assignments")
        .and_then(|a| a.get("default"))
        .and_then(|d| d.get("model"))
        .and_then(|m| m.as_str())
        .unwrap_or("");

    let Some(endpoints) = reg.get("endpoints").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for ep in endpoints {
        let ep_id = ep.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let ep_name = ep.get("name").and_then(|v| v.as_str()).unwrap_or(ep_id);
        let provider = ep
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("openai-compatible");
        let kind = ProviderKind::parse(provider);
        let base_url = ep
            .get("baseUrl")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| kind.default_base_url());
        let models = ep
            .get("models")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if models.is_empty() && ep_id == default_ep_id && !default_model.is_empty() {
            out.push(ConfiguredModel {
                endpoint_id: ep_id.to_string(),
                endpoint_name: ep_name.to_string(),
                provider: kind.as_str().to_string(),
                base_url: base_url.to_string(),
                model: default_model.to_string(),
                is_default: true,
                capabilities: detect_capabilities(kind, default_model, Some(ep)),
            });
            continue;
        }
        for m in models {
            let Some(model_id) = m.get("id").and_then(|v| v.as_str()).or_else(|| m.as_str())
            else {
                continue;
            };
            out.push(ConfiguredModel {
                endpoint_id: ep_id.to_string(),
                endpoint_name: ep_name.to_string(),
                provider: kind.as_str().to_string(),
                base_url: base_url.to_string(),
                model: model_id.to_string(),
                is_default: ep_id == default_ep_id && model_id == default_model,
                capabilities: detect_capabilities(kind, model_id, Some(ep)),
            });
        }
    }
    out
}

/// Switch active endpoint/model mid-session.
/// Accepts either `provider/model` or `model` (matching configured endpoints or preserving current endpoint).
pub fn switch_endpoint_model(current: &LlmEndpoint, target: &str) -> Result<LlmEndpoint, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("model specification cannot be empty".into());
    }
    let (prov_opt, model_id) = if let Some((left, right)) = trimmed.split_once('/') {
        let left_t = left.trim();
        let right_t = right.trim();
        // Distinguish provider/model (e.g. anthropic/claude-3-7-sonnet) from org/model (e.g. meta-llama/Llama-3).
        let is_known_provider = matches!(
            left_t.to_ascii_lowercase().as_str(),
            "anthropic" | "claude" | "gemini" | "google" | "openai" | "ollama" | "vllm" | "llamacpp" | "openai-compatible"
        );
        if is_known_provider && !right_t.is_empty() {
            (Some(left_t), right_t)
        } else {
            (None, trimmed)
        }
    } else {
        (None, trimmed)
    };

    if let Some(prov) = prov_opt {
        return resolve_endpoint_with_overrides(Some(prov), Some(model_id), None, None);
    }

    // Check configured models for an endpoint carrying this model id.
    let configured = list_configured_models();
    if let Some(found) = configured.iter().find(|m| m.model == model_id) {
        return resolve_endpoint_with_overrides(
            Some(&found.endpoint_id),
            Some(&found.model),
            None,
            None,
        );
    }

    // Otherwise keep current provider/endpoint and switch model id + re-detect capabilities.
    let mut updated = current.clone();
    updated.model = model_id.to_string();
    updated.capabilities = detect_capabilities(updated.kind, model_id, None);
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_detection_identifies_providers_and_overrides() {
        let claude = detect_capabilities(ProviderKind::Anthropic, "claude-3-7-sonnet-20250219", None);
        assert_eq!(claude.context_window, 200_000);
        assert!(claude.supports_tools);
        assert!(claude.supports_reasoning);

        let gemini = detect_capabilities(ProviderKind::Gemini, "gemini-2.5-flash", None);
        assert_eq!(gemini.context_window, 1_000_000);
        assert!(gemini.supports_vision);

        let custom = detect_capabilities(
            ProviderKind::Ollama,
            "custom-model",
            Some(&serde_json::json!({
                "contextWindow": 65536,
                "supportsTools": false
            })),
        );
        assert_eq!(custom.context_window, 65_536);
        assert!(!custom.supports_tools);
    }

    #[test]
    fn switch_endpoint_model_supports_provider_prefix_and_same_provider() {
        let base = LlmEndpoint {
            id: "ep1".into(),
            name: "Local Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let same = switch_endpoint_model(&base, "qwen2.5-coder:14b").unwrap();
        assert_eq!(same.kind, ProviderKind::Ollama);
        assert_eq!(same.model, "qwen2.5-coder:14b");
        assert_eq!(same.capabilities.context_window, 128_000);

        let switched = switch_endpoint_model(&base, "anthropic/claude-3-7-sonnet-latest").unwrap();
        assert_eq!(switched.kind, ProviderKind::Anthropic);
        assert_eq!(switched.model, "claude-3-7-sonnet-latest");
        assert_eq!(switched.base_url, "https://api.anthropic.com");
    }
}
