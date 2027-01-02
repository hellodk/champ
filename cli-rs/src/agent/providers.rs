//! Multi-provider endpoint resolution, capability detection, and mid-session model switching.

use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;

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
    Bedrock,
    VertexAi,
    AzureOpenAi,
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
            "bedrock" | "aws-bedrock" => Self::Bedrock,
            "vertex" | "vertex-ai" | "vertexai" => Self::VertexAi,
            "azure" | "azure-openai" | "azure_openai" => Self::AzureOpenAi,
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
            Self::Bedrock => "bedrock",
            Self::VertexAi => "vertex-ai",
            Self::AzureOpenAi => "azure-openai",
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
            Self::Bedrock => "https://bedrock-runtime.us-east-1.amazonaws.com",
            Self::VertexAi => "https://us-central1-aiplatform.googleapis.com",
            Self::AzureOpenAi => "https://api.openai.com",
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

/// Detect model capabilities from catalogue, explicit endpoint/model config, or well-known prefixes.
pub fn detect_capabilities(
    kind: ProviderKind,
    model: &str,
    endpoint_meta: Option<&Value>,
) -> ModelCapabilities {
    let m = model.trim().to_ascii_lowercase();
    let mut caps = if let Some(entry) =
        crate::providers::catalogue::ModelCatalogue::global().find(kind, model)
    {
        entry.to_capabilities()
    } else {
        match kind {
            ProviderKind::Anthropic | ProviderKind::Bedrock => ModelCapabilities {
                context_window: 200_000,
                max_output_tokens: 16_384,
                supports_tools: true,
                supports_streaming: true,
                supports_vision: true,
                supports_reasoning: m.contains("claude-3-7")
                    || m.contains("claude-4")
                    || m.contains("sonnet-4")
                    || m.contains("opus-4"),
            },
            ProviderKind::Gemini | ProviderKind::VertexAi => ModelCapabilities {
                context_window: 1_048_576,
                max_output_tokens: 65_536,
                supports_tools: true,
                supports_streaming: true,
                supports_vision: true,
                supports_reasoning: m.contains("2.5") || m.contains("thinking") || m.contains("3"),
            },
            ProviderKind::OpenAi | ProviderKind::AzureOpenAi => ModelCapabilities {
                context_window: if m.contains("gpt-4.1") {
                    1_000_000
                } else if m.contains("gpt-5") {
                    400_000
                } else if m.starts_with("o1") || m.starts_with("o3") || m.starts_with("o4") {
                    200_000
                } else {
                    128_000
                },
                max_output_tokens: 16_384,
                supports_tools: true,
                supports_streaming: true,
                supports_vision: m.contains("4o") || m.contains("4.1") || m.contains("gpt-5"),
                supports_reasoning: m.starts_with("o1")
                    || m.starts_with("o3")
                    || m.starts_with("o4")
                    || m.contains("gpt-5"),
            },
            _ => {
                let context_window = if m.contains("128k")
                    || m.contains("qwen2.5")
                    || m.contains("qwen3")
                    || m.contains("llama3.1")
                    || m.contains("llama3.2")
                    || m.contains("llama3.3")
                    || m.contains("mistral")
                {
                    128_000
                } else if m.contains("deepseek") {
                    65_536
                } else {
                    32_768
                };
                let known_tool_family = !m.contains("embed")
                    && (m.contains("qwen")
                        || m.contains("llama3.1")
                        || m.contains("llama3.2")
                        || m.contains("llama3.3")
                        || m.contains("llama-3")
                        || m.contains("mistral")
                        || m.contains("mixtral")
                        || m.contains("devstral")
                        || m.contains("codestral")
                        || m.contains("deepseek")
                        || m.contains("glm")
                        || m.contains("gemma")
                        || m.contains("phi-4")
                        || m.contains("command-r")
                        || m.contains("hermes")
                        || m.contains("functionary")
                        || m.contains("tool")
                        || m.contains("granite")
                        || m.contains("nemotron")
                        || m.contains("gpt-oss")
                        || m.contains("gpt-4")
                        || m.contains("gpt-5")
                        || m.contains("claude")
                        || m.contains("gemini"));
                ModelCapabilities {
                    context_window,
                    max_output_tokens: 4_096,
                    supports_tools: known_tool_family,
                    supports_streaming: true,
                    supports_vision: m.contains("vision") || m.contains("vl") || m.contains("4o"),
                    supports_reasoning: m.contains("r1")
                        || m.contains("qwq")
                        || m.contains("thinking"),
                }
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

    if let Ok(env_cw) = std::env::var("CHAMP_CONTEXT_WINDOW") {
        if let Ok(parsed) = env_cw.trim().parse::<usize>() {
            if parsed >= 1_024 {
                caps.context_window = parsed;
            }
        }
    }

    caps
}

/// Returns true if the user explicitly configured `contextWindow` for this endpoint/model
/// in `providers.json` or via `CHAMP_CONTEXT_WINDOW`.
pub fn has_explicit_context_window(endpoint_id: &str, model: &str) -> bool {
    if std::env::var("CHAMP_CONTEXT_WINDOW")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .is_some_and(|n| n >= 1_024)
    {
        return true;
    }
    let Ok(reg) = read_providers_document() else {
        return false;
    };
    let Some(eps) = reg.get("endpoints").and_then(|v| v.as_array()) else {
        return false;
    };
    let Some(ep) = eps
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(endpoint_id))
    else {
        return false;
    };
    if ep.get("contextWindow").and_then(|v| v.as_u64()).is_some() {
        return true;
    }
    ep.get("models")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|m| m.get("id").and_then(|s| s.as_str()) == Some(model))
        })
        .and_then(|entry| entry.get("contextWindow"))
        .and_then(|v| v.as_u64())
        .is_some()
}

pub(crate) fn parse_ollama_num_ctx_param(parameters: &str) -> Option<usize> {
    for line in parameters.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("num_ctx") {
            if let Some(val) = parts.next().and_then(|s| s.parse::<usize>().ok()) {
                if val >= 1_024 {
                    return Some(val);
                }
            }
        }
    }
    None
}

pub(crate) fn parse_ollama_ps_context(body: &Value, model: &str) -> Option<usize> {
    let models = body.get("models").and_then(|v| v.as_array())?;
    let target = model.trim().to_ascii_lowercase();
    for entry in models {
        let name = entry
            .get("name")
            .or_else(|| entry.get("model"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if name == target || name.starts_with(&format!("{target}:")) {
            if let Some(ctx) = entry.get("context_length").and_then(|v| v.as_u64()) {
                if ctx >= 1_024 {
                    return Some(ctx as usize);
                }
            }
        }
    }
    None
}

pub(crate) fn parse_ollama_show_context(body: &Value) -> Option<usize> {
    if let Some(params) = body.get("parameters").and_then(|v| v.as_str()) {
        if let Some(num_ctx) = parse_ollama_num_ctx_param(params) {
            return Some(num_ctx);
        }
    }
    if let Some(info) = body.get("model_info").and_then(|v| v.as_object()) {
        for (k, v) in info {
            if k.ends_with(".context_length") || k == "context_length" {
                if let Some(ctx) = v.as_u64() {
                    if ctx >= 1_024 {
                        return Some(ctx as usize);
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn parse_openai_models_context(body: &Value, model: &str) -> Option<usize> {
    let data = body.get("data").and_then(|v| v.as_array())?;
    let target = model.trim().to_ascii_lowercase();
    for entry in data {
        let id = entry
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if id != target {
            continue;
        }
        for key in [
            "max_model_len",
            "context_length",
            "context_window",
            "max_input_tokens",
        ] {
            if let Some(ctx) = entry.get(key).and_then(|v| v.as_u64()) {
                if ctx >= 1_024 {
                    return Some(ctx as usize);
                }
            }
        }
    }
    None
}

/// Best-effort, fast-timeout runtime probe for the active context window on local /
/// OpenAI-compatible servers. Explicit configuration (`CHAMP_CONTEXT_WINDOW` or
/// `providers.json` `contextWindow`) always takes precedence.
pub async fn probe_effective_context_window(ep: &LlmEndpoint) -> Option<usize> {
    if has_explicit_context_window(&ep.id, &ep.model) {
        return None;
    }
    if !matches!(
        ep.kind,
        ProviderKind::Ollama
            | ProviderKind::LlamaCpp
            | ProviderKind::Vllm
            | ProviderKind::OpenAiCompatible
    ) {
        return None;
    }
    let client = crate::tls::apply_tls_and_proxy(
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(800))
            .timeout(std::time::Duration::from_millis(1500)),
    )
    .ok()?
    .build()
    .ok()?;
    let base = ep.base_url.trim_end_matches('/');
    match ep.kind {
        ProviderKind::Ollama => {
            if let Ok(resp) = client.get(format!("{base}/api/ps")).send().await {
                if resp.status().is_success() {
                    if let Ok(body) = resp.json::<Value>().await {
                        if let Some(ctx) = parse_ollama_ps_context(&body, &ep.model) {
                            return Some(ctx);
                        }
                    }
                }
            }
            if let Ok(resp) = client
                .post(format!("{base}/api/show"))
                .json(&serde_json::json!({ "name": ep.model }))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(body) = resp.json::<Value>().await {
                        return parse_ollama_show_context(&body);
                    }
                }
            }
            None
        }
        ProviderKind::LlamaCpp | ProviderKind::Vllm | ProviderKind::OpenAiCompatible => {
            let url = if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            };
            let mut req = client.get(&url);
            if let Some(key) = &ep.api_key {
                if !key.is_empty() {
                    req = req.bearer_auth(key);
                }
            }
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body = resp.json::<Value>().await.ok()?;
            parse_openai_models_context(&body, &ep.model)
        }
        _ => None,
    }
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

pub fn fallback_env_var_for_keyring_id(id: &str) -> String {
    match id {
        "champ.claude.apiKey" => "ANTHROPIC_API_KEY".into(),
        "champ.openai.apiKey" => "OPENAI_API_KEY".into(),
        "champ.gemini.apiKey" => "GEMINI_API_KEY".into(),
        "champ.ollama.apiKey" => "OLLAMA_API_KEY".into(),
        "champ.llamacpp.apiKey" => "LLAMACPP_API_KEY".into(),
        "champ.vllm.apiKey" => "VLLM_API_KEY".into(),
        "champ.openaiCompatible.apiKey" => "OPENAI_COMPATIBLE_API_KEY".into(),
        other => {
            let mut sanitized = String::new();
            let mut prev_us = false;
            for ch in other.chars() {
                if ch.is_ascii_alphanumeric() {
                    sanitized.push(ch.to_ascii_uppercase());
                    prev_us = false;
                } else if !prev_us && !sanitized.is_empty() {
                    sanitized.push('_');
                    prev_us = true;
                }
            }
            let trimmed = sanitized.trim_end_matches('_');
            format!("CHAMP_SECRET_{trimmed}")
        }
    }
}

pub fn read_os_keyring_secret(id: &str) -> Option<String> {
    let env_name = fallback_env_var_for_keyring_id(id);
    if let Ok(v) = std::env::var(&env_name) {
        if !v.trim().is_empty() {
            return Some(v);
        }
    }
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS")?;
        let out = Command::new("secret-tool")
            .args(["lookup", "service", "champ", "account", id])
            .output()
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("security")
            .args(["find-generic-password", "-a", id, "-s", "champ", "-w"])
            .output()
            .ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

pub(crate) fn resolve_credential(ep: &Value, kind: ProviderKind) -> Option<String> {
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
            } else if kind_str == "keyring" {
                if let Some(id) = obj.get("id").and_then(|v| v.as_str()) {
                    if let Some(secret) = read_os_keyring_secret(id) {
                        return Some(secret);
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

fn is_cloud_provider_str(provider: &str) -> bool {
    matches!(
        provider.trim().to_ascii_lowercase().as_str(),
        "anthropic" | "claude" | "openai" | "gemini" | "google"
    )
}

fn is_known_provider_token(token: &str) -> bool {
    matches!(
        token.trim().to_ascii_lowercase().as_str(),
        "anthropic"
            | "claude"
            | "gemini"
            | "google"
            | "openai"
            | "ollama"
            | "vllm"
            | "llamacpp"
            | "llama.cpp"
            | "openai-compatible"
            | "openai_compatible"
            | "openaicompatible"
    )
}

fn is_endpoint_enabled(ep: &Value) -> bool {
    ep.get("enabled").and_then(|v| v.as_bool()) != Some(false)
}

fn first_model_id_on_endpoint(ep: &Value) -> Option<&str> {
    ep.get("models")
        .and_then(|m| m.as_array())
        .and_then(|a| {
            a.iter()
                .find(|entry| {
                    let id = entry
                        .get("id")
                        .and_then(|s| s.as_str())
                        .or_else(|| entry.as_str())
                        .unwrap_or("");
                    let is_embed = entry
                        .get("capabilitySet")
                        .and_then(|cs| cs.get("embeddings"))
                        .and_then(|e| e.as_str())
                        == Some("yes")
                        && entry
                            .get("capabilitySet")
                            .and_then(|cs| cs.get("chat"))
                            .and_then(|c| c.as_str())
                            == Some("no");
                    !id.is_empty() && !is_embed
                })
                .or_else(|| a.first())
        })
        .and_then(|first| {
            first
                .get("id")
                .and_then(|s| s.as_str())
                .or_else(|| first.as_str())
        })
        .filter(|s| !s.is_empty())
}

fn read_workspace_provider_ref(workspace: Option<&Path>) -> Option<Value> {
    let ws = workspace?;
    let path = ws.join(".champ").join("provider.json");
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn provider_matches_override(ep: &Value, prov: &str) -> bool {
    let p_low = prov.trim().to_ascii_lowercase();
    let ep_id = ep.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if ep_id == prov {
        return true;
    }
    if ep
        .get("name")
        .and_then(|v| v.as_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(&p_low))
    {
        return true;
    }
    if let Some(ep_prov) = ep.get("provider").and_then(|v| v.as_str()) {
        let ep_low = ep_prov.to_ascii_lowercase();
        if ep_low == p_low {
            return true;
        }
        if matches!(
            (ep_low.as_str(), p_low.as_str()),
            ("claude", "anthropic") | ("anthropic", "claude")
        ) {
            return true;
        }
    }
    false
}

fn endpoint_score_for_preference(ep: &Value, preference: &str) -> i64 {
    let prov = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    let kind = ProviderKind::parse(prov);
    let model = first_model_id_on_endpoint(ep).unwrap_or("");
    let caps = detect_capabilities(kind, model, Some(ep));
    let is_cloud = is_cloud_provider_str(prov);
    let is_default = ep.get("isDefault").and_then(|v| v.as_bool()) == Some(true);
    let mut score: i64 = 0;
    if first_model_id_on_endpoint(ep).is_some() {
        score += 1_000;
    }
    match preference {
        "quality" => {
            score += (caps.context_window as i64) / 1000;
            if is_cloud {
                score += 200;
            }
        }
        "fast" => {
            if !is_cloud {
                score += 200;
            }
            if model.contains("mini")
                || model.contains("flash")
                || model.contains("haiku")
                || model.contains("3b")
                || model.contains("7b")
                || model.contains("8b")
            {
                score += 100;
            }
        }
        _ => {
            if is_default {
                score += 150;
            }
        }
    }
    score
}

fn pick_from_candidates<'a>(
    candidates: &[&'a Value],
    reg: &Value,
    task: &str,
    preference: &str,
) -> Option<(&'a Value, Option<String>)> {
    if candidates.is_empty() {
        return None;
    }
    let assignments = reg.get("assignments").and_then(|a| a.as_object());
    for key in [task, "default"] {
        if let Some(asn) = assignments.and_then(|a| a.get(key)) {
            let ep_id = asn.get("endpointId").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(ep) = candidates
                .iter()
                .copied()
                .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(ep_id))
            {
                let m = asn
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                return Some((ep, m));
            }
        }
    }
    let best = candidates
        .iter()
        .copied()
        .max_by_key(|ep| endpoint_score_for_preference(ep, preference))?;
    Some((best, None))
}

fn resolve_from_registry<'a>(
    reg: &'a Value,
    endpoints: &'a [Value],
    ws_ref: Option<&Value>,
    task: &str,
    eff_provider_override: Option<&str>,
) -> Option<(&'a Value, Option<String>)> {
    if let Some(prov) = eff_provider_override {
        let ep = endpoints
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(prov))
            .or_else(|| {
                endpoints
                    .iter()
                    .find(|e| provider_matches_override(e, prov))
            })?;
        return Some((ep, None));
    }

    // 1. Workspace override: <workspace>/.champ/provider.json
    if let Some(wr) = ws_ref {
        let ws_model = wr
            .get("taskModels")
            .and_then(|tm| tm.get(task))
            .or_else(|| wr.get("model"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        if let Some(ws_ep) = wr
            .get("endpoint")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            if let Some(ep) = endpoints
                .iter()
                .find(|e| provider_matches_override(e, ws_ep))
            {
                return Some((ep, ws_model));
            }
        }
    }

    let enabled: Vec<&Value> = endpoints
        .iter()
        .filter(|e| is_endpoint_enabled(e))
        .collect();
    let pool_source = if enabled.is_empty() {
        endpoints.iter().collect::<Vec<&Value>>()
    } else {
        enabled
    };

    let routing_mode = reg
        .get("routingMode")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");

    // 2. Selection (pinned target, or auto routing scope/pool)
    if let Some(sel) = reg.get("selection").and_then(|v| v.as_object()) {
        if let Some(pinned) = sel.get("pinned").and_then(|v| v.as_object()) {
            let pin_ep = pinned
                .get("endpointId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let pin_model = pinned
                .get("modelId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(ep) = pool_source
                .iter()
                .copied()
                .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(pin_ep))
            {
                return Some((ep, pin_model));
            }
        }

        if routing_mode != "manual" {
            let sel_pref = sel
                .get("preference")
                .and_then(|v| v.as_str())
                .unwrap_or("balanced");
            if let Some(scope) = sel.get("scope").and_then(|v| v.as_object()) {
                match scope.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
                    "endpoint" => {
                        let target_id = scope
                            .get("endpointId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if let Some(ep) = pool_source
                            .iter()
                            .copied()
                            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(target_id))
                        {
                            return pick_from_candidates(&[ep], reg, task, sel_pref);
                        }
                    }
                    "pool" => {
                        let pool_id = scope.get("poolId").and_then(|v| v.as_str()).unwrap_or("");
                        if let Some(pool) =
                            reg.get("pools").and_then(|p| p.as_array()).and_then(|arr| {
                                arr.iter().find(|p| {
                                    p.get("id").and_then(|v| v.as_str()) == Some(pool_id)
                                        || p.get("name").and_then(|v| v.as_str()) == Some(pool_id)
                                })
                            })
                        {
                            let pool_ids: Vec<&str> = pool
                                .get("endpointIds")
                                .and_then(|v| v.as_array())
                                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                                .unwrap_or_default();
                            let allow_cloud = pool
                                .get("routing")
                                .and_then(|r| r.get("allowCloud"))
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let pref = pool
                                .get("routing")
                                .and_then(|r| r.get("preference"))
                                .and_then(|v| v.as_str())
                                .unwrap_or(sel_pref);
                            let candidates: Vec<&Value> = pool_source
                                .iter()
                                .copied()
                                .filter(|e| {
                                    let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                                    let prov =
                                        e.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                                    pool_ids.contains(&id)
                                        && (allow_cloud || !is_cloud_provider_str(prov))
                                })
                                .collect();
                            if let Some(picked) = pick_from_candidates(&candidates, reg, task, pref)
                            {
                                return Some(picked);
                            }
                        }
                    }
                    "global" => {
                        let allow_cloud = scope
                            .get("allowCloud")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let candidates: Vec<&Value> = pool_source
                            .iter()
                            .copied()
                            .filter(|e| {
                                let prov = e.get("provider").and_then(|v| v.as_str()).unwrap_or("");
                                allow_cloud || !is_cloud_provider_str(prov)
                            })
                            .collect();
                        if let Some(picked) = pick_from_candidates(&candidates, reg, task, sel_pref)
                        {
                            return Some(picked);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 3. Task assignments: task -> default
    let assignments = reg.get("assignments").and_then(|a| a.as_object());
    for key in [task, "default"] {
        if let Some(asn) = assignments.and_then(|a| a.get(key)) {
            let ep_id = asn.get("endpointId").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(ep) = pool_source
                .iter()
                .copied()
                .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(ep_id))
                .or_else(|| {
                    endpoints
                        .iter()
                        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(ep_id))
                })
            {
                let m = asn
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                return Some((ep, m));
            }
        }
    }

    // 4. Endpoint marked isDefault -> first enabled -> first
    pool_source
        .iter()
        .copied()
        .find(|e| e.get("isDefault").and_then(|v| v.as_bool()) == Some(true))
        .or_else(|| pool_source.first().copied())
        .or_else(|| endpoints.first())
        .map(|ep| (ep, None))
}

pub fn resolve_endpoint_with_workspace(
    workspace: Option<&Path>,
    task: &str,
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

    let mut eff_provider_override = provider_override
        .or(env_provider.as_deref())
        .map(str::to_string);
    let eff_base_override = base_url_override.or(env_url.as_deref());
    let mut eff_model_override = model_override.or(env_model.as_deref()).map(str::to_string);

    let reg = read_providers_document().unwrap_or_else(|_| serde_json::json!({}));
    let endpoints = reg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    // Support `--model <endpoint-id>/<model>` or `--model <provider>/<model>` when `--provider` is absent.
    if eff_provider_override.is_none() {
        if let Some(ref m) = eff_model_override {
            if let Some((left, right)) = m.split_once('/') {
                let left_t = left.trim();
                let right_t = right.trim();
                let is_ep = endpoints.iter().any(|e| {
                    e.get("id").and_then(|v| v.as_str()) == Some(left_t)
                        || e.get("name")
                            .and_then(|v| v.as_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case(left_t))
                });
                if (is_ep || is_known_provider_token(left_t)) && !right_t.is_empty() {
                    eff_provider_override = Some(left_t.to_string());
                    eff_model_override = Some(right_t.to_string());
                }
            }
        }
    }

    // Fast path when explicit base URL + model are supplied without needing registry.
    if let (Some(url), Some(model)) = (eff_base_override, eff_model_override.as_deref()) {
        let kind = eff_provider_override
            .as_deref()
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

    let ws_ref = read_workspace_provider_ref(workspace);
    let ws_fallback_model = ws_ref.as_ref().and_then(|wr| {
        wr.get("taskModels")
            .and_then(|tm| tm.get(task))
            .or_else(|| wr.get("model"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    });

    if let Some((ep, assigned_model)) = resolve_from_registry(
        &reg,
        &endpoints,
        ws_ref.as_ref(),
        task,
        eff_provider_override.as_deref(),
    ) {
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
            .or(eff_provider_override.as_deref())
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
        let reg_default_model = reg
            .get("assignments")
            .and_then(|a| a.get(task).or_else(|| a.get("default")))
            .and_then(|d| d.get("model"))
            .and_then(|m| m.as_str())
            .filter(|s| !s.is_empty());
        let model = eff_model_override
            .or(assigned_model)
            .or_else(|| {
                if eff_provider_override.is_none() {
                    ws_fallback_model
                } else {
                    None
                }
            })
            .or_else(|| first_model_id_on_endpoint(ep).map(str::to_string))
            .or_else(|| reg_default_model.map(str::to_string))
            .unwrap_or_else(|| "llama3.2".to_string());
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
    if let Some(prov) = eff_provider_override.as_deref() {
        let kind = ProviderKind::parse(prov);
        let model = eff_model_override
            .as_deref()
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

pub fn resolve_endpoint_with_overrides(
    provider_override: Option<&str>,
    model_override: Option<&str>,
    base_url_override: Option<&str>,
    api_key_override: Option<&str>,
) -> Result<LlmEndpoint, String> {
    resolve_endpoint_with_workspace(
        None,
        "coding",
        provider_override,
        model_override,
        base_url_override,
        api_key_override,
    )
}

/// Resolve ordered fallback endpoints when `selection.failover.enabled` is true in `providers.json`.
/// Respects `selection.failover.maxAttempts` (clamped to `1..=3`) and active pool membership / `allowCloud`.
pub fn resolve_failover_candidates(
    _workspace: Option<&Path>,
    primary: &LlmEndpoint,
) -> Vec<LlmEndpoint> {
    let Ok(reg) = read_providers_document() else {
        return Vec::new();
    };
    let failover = reg.get("selection").and_then(|s| s.get("failover"));
    let enabled = failover
        .and_then(|f| f.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !enabled {
        return Vec::new();
    }
    let max_attempts = failover
        .and_then(|f| f.get("maxAttempts"))
        .and_then(|v| v.as_u64())
        .unwrap_or(2)
        .clamp(1, 3) as usize;
    let max_fallbacks = max_attempts.saturating_sub(1);
    if max_fallbacks == 0 {
        return Vec::new();
    }
    let Some(endpoints) = reg.get("endpoints").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let scope = reg.get("selection").and_then(|s| s.get("scope"));
    let scope_kind = scope
        .and_then(|s| s.get("kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("global");
    let (pool_ids, allow_cloud): (Option<Vec<&str>>, bool) = if scope_kind == "pool" {
        let pool_id = scope
            .and_then(|s| s.get("poolId"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(pool) = reg.get("pools").and_then(|p| p.as_array()).and_then(|arr| {
            arr.iter().find(|p| {
                p.get("id").and_then(|v| v.as_str()) == Some(pool_id)
                    || p.get("name").and_then(|v| v.as_str()) == Some(pool_id)
            })
        }) {
            let ids = pool
                .get("endpointIds")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let ac = pool
                .get("routing")
                .and_then(|r| r.get("allowCloud"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            (Some(ids), ac)
        } else {
            (None, false)
        }
    } else {
        let ac = scope
            .and_then(|s| s.get("allowCloud"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        (None, ac)
    };

    let mut out = Vec::new();
    for ep in endpoints {
        if out.len() >= max_fallbacks {
            break;
        }
        if ep.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
            continue;
        }
        let id = ep.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if id.is_empty() || id == primary.id {
            continue;
        }
        if let Some(ref ids) = pool_ids {
            if !ids.contains(&id) {
                continue;
            }
        }
        let prov_str = ep
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("openai-compatible");
        if !allow_cloud && is_cloud_provider_str(prov_str) {
            continue;
        }
        let kind = ProviderKind::parse(prov_str);
        let base_url = ep
            .get("baseUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| kind.default_base_url())
            .to_string();
        let name = ep
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let model = first_model_id_on_endpoint(ep)
            .map(str::to_string)
            .unwrap_or_else(|| primary.model.clone());
        let api_key = resolve_credential(ep, kind);
        let capabilities = detect_capabilities(kind, &model, Some(ep));
        out.push(LlmEndpoint {
            id: id.to_string(),
            name,
            kind,
            base_url,
            model,
            api_key,
            capabilities,
        });
    }
    out
}

/// Produce a descriptive routing explanation for `routing_state.rs`.
pub fn describe_routing_reason(
    workspace: Option<&Path>,
    ep: &LlmEndpoint,
    failover_from: Option<&str>,
) -> String {
    if let Some(from) = failover_from {
        return format!(
            "failover from '{}' -> '{}' ({}/{})",
            from,
            ep.name,
            ep.kind.as_str(),
            ep.model
        );
    }
    if let Some(ws) = workspace {
        if let Some(ws_ref) = crate::config_cmd::read_workspace_ref(ws) {
            let pinned_id = ws_ref
                .get("endpoint")
                .or_else(|| ws_ref.get("endpointId"))
                .and_then(|v| v.as_str());
            if pinned_id == Some(ep.id.as_str()) {
                return format!("workspace .champ/provider.json pinned '{}'", ep.name);
            }
        }
    }
    if let Ok(reg) = read_providers_document() {
        if let Some(sel) = reg.get("selection") {
            if sel
                .get("pinned")
                .and_then(|p| p.get("endpointId"))
                .and_then(|v| v.as_str())
                == Some(ep.id.as_str())
            {
                return format!("selection.pinned -> '{}'", ep.name);
            }
            if let Some(scope) = sel.get("scope") {
                if let Some(kind) = scope.get("kind").and_then(|v| v.as_str()) {
                    let pref = sel
                        .get("preference")
                        .and_then(|v| v.as_str())
                        .unwrap_or("balanced");
                    return format!(
                        "selection.scope={kind} (preference={pref}) -> '{}'",
                        ep.name
                    );
                }
            }
        }
    }
    format!("active endpoint '{}'", ep.name)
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
            let Some(model_id) = m.get("id").and_then(|v| v.as_str()).or_else(|| m.as_str()) else {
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

fn build_endpoint_from_registry_entry(ep: &Value, model: &str) -> LlmEndpoint {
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
        .map(ProviderKind::parse)
        .unwrap_or(ProviderKind::OpenAiCompatible);
    let base_url = ep
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| kind.default_base_url().to_string());
    let api_key = resolve_credential(ep, kind);
    let capabilities = detect_capabilities(kind, model, Some(ep));
    LlmEndpoint {
        id,
        name,
        kind,
        base_url,
        model: model.to_string(),
        api_key,
        capabilities,
    }
}

fn find_registry_endpoint_by_id_or_name<'a>(
    endpoints: &'a [Value],
    token: &str,
) -> Option<&'a Value> {
    endpoints
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(token))
        .or_else(|| {
            endpoints.iter().find(|e| {
                e.get("name")
                    .and_then(|v| v.as_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(token))
            })
        })
}

/// Switch active endpoint/model mid-session.
/// Accepts `endpoint_id/model`, `provider/model`, `org/model`, or `model`.
pub fn switch_endpoint_model(current: &LlmEndpoint, target: &str) -> Result<LlmEndpoint, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("model specification cannot be empty".into());
    }
    let reg = read_providers_document().unwrap_or_else(|_| serde_json::json!({}));
    let endpoints = reg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let configured = list_configured_models();

    if let Some((left, right)) = trimmed.split_once('/') {
        let left_t = left.trim();
        let right_t = right.trim();
        if !right_t.is_empty() {
            // 1. Explicit configured endpoint id/name prefix (supports `ep_1/meta-llama/Llama-3`).
            if let Some(ep) = find_registry_endpoint_by_id_or_name(&endpoints, left_t) {
                return Ok(build_endpoint_from_registry_entry(ep, right_t));
            }

            // 2. Exact match on a configured org/model (e.g. `meta-llama/Llama-3` on OpenRouter/vLLM).
            if let Some(found) = configured
                .iter()
                .find(|m| m.endpoint_id == current.id && m.model == trimmed)
                .or_else(|| configured.iter().find(|m| m.model == trimmed))
            {
                if let Some(ep) =
                    find_registry_endpoint_by_id_or_name(&endpoints, &found.endpoint_id)
                {
                    return Ok(build_endpoint_from_registry_entry(ep, &found.model));
                }
            }

            // 3. Explicit provider prefix (e.g. `anthropic/claude-3-7-sonnet-latest`).
            if is_known_provider_token(left_t) {
                let target_kind = ProviderKind::parse(left_t);
                // Prefer a configured endpoint that explicitly lists this model under the provider.
                if let Some(found) = configured
                    .iter()
                    .find(|m| {
                        m.endpoint_id == current.id
                            && ProviderKind::parse(&m.provider) == target_kind
                            && m.model == right_t
                    })
                    .or_else(|| {
                        configured.iter().find(|m| {
                            ProviderKind::parse(&m.provider) == target_kind && m.model == right_t
                        })
                    })
                {
                    if let Some(ep) =
                        find_registry_endpoint_by_id_or_name(&endpoints, &found.endpoint_id)
                    {
                        return Ok(build_endpoint_from_registry_entry(ep, &found.model));
                    }
                }
                if let Some(ep) = endpoints
                    .iter()
                    .find(|e| provider_matches_override(e, left_t))
                {
                    return Ok(build_endpoint_from_registry_entry(ep, right_t));
                }
                let api_key = resolve_credential(&Value::Null, target_kind);
                let capabilities = detect_capabilities(target_kind, right_t, None);
                return Ok(LlmEndpoint {
                    id: target_kind.as_str().into(),
                    name: target_kind.as_str().into(),
                    kind: target_kind,
                    base_url: target_kind.default_base_url().to_string(),
                    model: right_t.to_string(),
                    api_key,
                    capabilities,
                });
            }
        }
    } else if let Some(found) = configured
        .iter()
        .find(|m| m.endpoint_id == current.id && m.model == trimmed)
        .or_else(|| configured.iter().find(|m| m.model == trimmed))
    {
        if let Some(ep) = find_registry_endpoint_by_id_or_name(&endpoints, &found.endpoint_id) {
            return Ok(build_endpoint_from_registry_entry(ep, &found.model));
        }
    }

    // Keep current provider/endpoint (preserving explicit provider & base_url) and switch model id.
    let mut updated = current.clone();
    updated.model = trimmed.to_string();
    let current_ep_entry = find_registry_endpoint_by_id_or_name(&endpoints, &current.id);
    updated.capabilities = detect_capabilities(updated.kind, trimmed, current_ep_entry);
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_detection_identifies_providers_and_overrides() {
        let claude =
            detect_capabilities(ProviderKind::Anthropic, "claude-3-7-sonnet-20250219", None);
        assert_eq!(claude.context_window, 200_000);
        assert!(claude.supports_tools);
        assert!(claude.supports_reasoning);

        let gemini = detect_capabilities(ProviderKind::Gemini, "gemini-2.5-flash", None);
        assert_eq!(gemini.context_window, 1_048_576);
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

        // Unknown local model defaults conservatively to XML fallback unless metadata opts in.
        let unknown = detect_capabilities(ProviderKind::Ollama, "my-finetune:7b", None);
        assert!(!unknown.supports_tools);

        let unknown_opt_in = detect_capabilities(
            ProviderKind::Ollama,
            "my-finetune:7b",
            Some(&serde_json::json!({ "supportsTools": true })),
        );
        assert!(unknown_opt_in.supports_tools);

        let known = detect_capabilities(ProviderKind::Ollama, "qwen2.5-coder:14b", None);
        assert!(known.supports_tools);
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

    #[test]
    fn switch_endpoint_model_ignores_champ_base_url_and_picks_matching_provider_endpoint() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_base = std::env::var("CHAMP_BASE_URL").ok();
        let home =
            std::env::temp_dir().join(format!("champ-switch-model-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".champ")).unwrap();
        let reg = serde_json::json!({
            "version": 1,
            "endpoints": [
                {
                    "id": "ep_vllm_a",
                    "name": "Local Qwen",
                    "provider": "openai-compatible",
                    "baseUrl": "http://10.0.0.1:8000",
                    "enabled": true,
                    "models": [{ "id": "qwen-9b" }]
                },
                {
                    "id": "ep_vllm_b",
                    "name": "Local Gemma",
                    "provider": "openai-compatible",
                    "baseUrl": "http://10.0.0.2:8000",
                    "enabled": true,
                    "models": [{ "id": "gemma-12b" }]
                }
            ]
        });
        std::fs::write(
            home.join(".champ/providers.json"),
            serde_json::to_string_pretty(&reg).unwrap(),
        )
        .unwrap();
        std::env::set_var("CHAMP_HOME", &home);
        std::env::set_var("CHAMP_BASE_URL", "http://127.0.0.1:9999");

        let current = LlmEndpoint {
            id: "ep_vllm_a".into(),
            name: "Local Qwen".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "http://10.0.0.1:8000".into(),
            model: "qwen-9b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "qwen-9b", None),
        };

        let by_ep = switch_endpoint_model(&current, "ep_vllm_b/gemma-12b").unwrap();
        assert_eq!(by_ep.id, "ep_vllm_b");
        assert_eq!(by_ep.model, "gemma-12b");
        assert_eq!(by_ep.base_url, "http://10.0.0.2:8000");

        let by_provider = switch_endpoint_model(&current, "openai-compatible/gemma-12b").unwrap();
        assert_eq!(by_provider.id, "ep_vllm_b");
        assert_eq!(by_provider.model, "gemma-12b");
        assert_eq!(by_provider.base_url, "http://10.0.0.2:8000");

        match prev_home {
            Some(v) => std::env::set_var("CHAMP_HOME", v),
            None => std::env::remove_var("CHAMP_HOME"),
        }
        match prev_base {
            Some(v) => std::env::set_var("CHAMP_BASE_URL", v),
            None => std::env::remove_var("CHAMP_BASE_URL"),
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn runtime_context_parsers_extract_ollama_and_openai_limits() {
        let ps = serde_json::json!({
            "models": [
                { "name": "qwen3:9b", "context_length": 16384 }
            ]
        });
        assert_eq!(parse_ollama_ps_context(&ps, "qwen3:9b"), Some(16_384));
        assert_eq!(parse_ollama_ps_context(&ps, "other"), None);

        let show_with_param = serde_json::json!({
            "parameters": "temperature 0.7\nnum_ctx 8192\n",
            "model_info": { "qwen2.context_length": 131072 }
        });
        // Explicit num_ctx parameter takes precedence over nominal model_info context_length.
        assert_eq!(parse_ollama_show_context(&show_with_param), Some(8_192));

        let show_model_info_only = serde_json::json!({
            "model_info": { "llama.context_length": 32768 }
        });
        assert_eq!(
            parse_ollama_show_context(&show_model_info_only),
            Some(32_768)
        );

        let oai_models = serde_json::json!({
            "data": [
                { "id": "qwen-9b", "max_model_len": 24576 }
            ]
        });
        assert_eq!(
            parse_openai_models_context(&oai_models, "qwen-9b"),
            Some(24_576)
        );
    }

    #[test]
    fn describe_routing_reason_reports_failover_and_active() {
        let ep = LlmEndpoint {
            id: "ep-fallback".into(),
            name: "fallback-openai".into(),
            kind: ProviderKind::OpenAi,
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4o".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::OpenAi, "gpt-4o", None),
        };
        let reason = describe_routing_reason(None, &ep, Some("primary-anthropic"));
        assert!(reason.contains("failover from 'primary-anthropic' -> 'fallback-openai'"));
        let active = describe_routing_reason(None, &ep, None);
        assert!(!active.is_empty());
    }
}
