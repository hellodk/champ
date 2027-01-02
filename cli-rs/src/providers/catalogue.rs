//! Catwalk-compatible model catalogue with embedded baseline and local/remote override merging.
//!
//! Eliminates brittle model-name prefix guessing as the sole source of capability metadata.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::agent::providers::{ModelCapabilities, ProviderKind};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub context_window: usize,
    pub max_output_tokens: usize,
    #[serde(default = "default_true")]
    pub supports_tools: bool,
    #[serde(default = "default_true")]
    pub supports_streaming: bool,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_reasoning: bool,
    #[serde(default)]
    pub deprecated: bool,
    #[serde(default)]
    pub cost_per_1m_input_usd: Option<f64>,
    #[serde(default)]
    pub cost_per_1m_output_usd: Option<f64>,
}

fn default_true() -> bool {
    true
}

impl ModelEntry {
    pub fn to_capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            supports_tools: self.supports_tools,
            supports_streaming: self.supports_streaming,
            supports_vision: self.supports_vision,
            supports_reasoning: self.supports_reasoning,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogue {
    pub schema_version: u32,
    pub models: Vec<ModelEntry>,
}

impl ModelCatalogue {
    /// Embedded curated baseline catalogue for common cloud and local models.
    pub fn embedded_baseline() -> Self {
        Self {
            schema_version: 1,
            models: vec![
                ModelEntry {
                    id: "claude-opus-4-20250514".into(),
                    name: "Claude Opus 4".into(),
                    provider: "anthropic".into(),
                    context_window: 200_000,
                    max_output_tokens: 32_000,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(15.0),
                    cost_per_1m_output_usd: Some(75.0),
                },
                ModelEntry {
                    id: "claude-sonnet-4-20250514".into(),
                    name: "Claude Sonnet 4".into(),
                    provider: "anthropic".into(),
                    context_window: 200_000,
                    max_output_tokens: 16_384,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(3.0),
                    cost_per_1m_output_usd: Some(15.0),
                },
                ModelEntry {
                    id: "claude-3-7-sonnet-latest".into(),
                    name: "Claude 3.7 Sonnet".into(),
                    provider: "anthropic".into(),
                    context_window: 200_000,
                    max_output_tokens: 8_192,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(3.0),
                    cost_per_1m_output_usd: Some(15.0),
                },
                ModelEntry {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    provider: "openai".into(),
                    context_window: 400_000,
                    max_output_tokens: 128_000,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(1.25),
                    cost_per_1m_output_usd: Some(10.0),
                },
                ModelEntry {
                    id: "gpt-4.1".into(),
                    name: "GPT-4.1".into(),
                    provider: "openai".into(),
                    context_window: 1_000_000,
                    max_output_tokens: 32_768,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: false,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(2.0),
                    cost_per_1m_output_usd: Some(8.0),
                },
                ModelEntry {
                    id: "gpt-4o".into(),
                    name: "GPT-4o".into(),
                    provider: "openai".into(),
                    context_window: 128_000,
                    max_output_tokens: 16_384,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: false,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(2.5),
                    cost_per_1m_output_usd: Some(10.0),
                },
                ModelEntry {
                    id: "o4-mini".into(),
                    name: "OpenAI o4-mini".into(),
                    provider: "openai".into(),
                    context_window: 200_000,
                    max_output_tokens: 100_000,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(1.1),
                    cost_per_1m_output_usd: Some(4.4),
                },
                ModelEntry {
                    id: "o3".into(),
                    name: "OpenAI o3".into(),
                    provider: "openai".into(),
                    context_window: 200_000,
                    max_output_tokens: 100_000,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(10.0),
                    cost_per_1m_output_usd: Some(40.0),
                },
                ModelEntry {
                    id: "gemini-2.5-pro".into(),
                    name: "Gemini 2.5 Pro".into(),
                    provider: "gemini".into(),
                    context_window: 1_048_576,
                    max_output_tokens: 65_536,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(1.25),
                    cost_per_1m_output_usd: Some(10.0),
                },
                ModelEntry {
                    id: "gemini-2.5-flash".into(),
                    name: "Gemini 2.5 Flash".into(),
                    provider: "gemini".into(),
                    context_window: 1_048_576,
                    max_output_tokens: 65_536,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(0.15),
                    cost_per_1m_output_usd: Some(0.60),
                },
                ModelEntry {
                    id: "qwen2.5-coder:32b".into(),
                    name: "Qwen 2.5 Coder 32B".into(),
                    provider: "ollama".into(),
                    context_window: 32_768,
                    max_output_tokens: 8_192,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: false,
                    supports_reasoning: false,
                    deprecated: false,
                    cost_per_1m_input_usd: Some(0.0),
                    cost_per_1m_output_usd: Some(0.0),
                },
            ],
        }
    }

    /// Merge an external (user or signed remote) JSON catalogue over this baseline.
    /// Entries with matching `(provider, id)` replace the baseline; new entries are appended.
    pub fn merge_override_json(&mut self, raw_json: &str) -> Result<usize, String> {
        let incoming: ModelCatalogue = serde_json::from_str(raw_json)
            .map_err(|e| format!("invalid model catalogue JSON: {e}"))?;
        let mut index: HashMap<(String, String), usize> = self
            .models
            .iter()
            .enumerate()
            .map(|(i, m)| {
                (
                    (m.provider.to_ascii_lowercase(), m.id.to_ascii_lowercase()),
                    i,
                )
            })
            .collect();

        let mut merged = 0usize;
        for entry in incoming.models {
            let key = (
                entry.provider.to_ascii_lowercase(),
                entry.id.to_ascii_lowercase(),
            );
            if let Some(&pos) = index.get(&key) {
                self.models[pos] = entry;
            } else {
                index.insert(key, self.models.len());
                self.models.push(entry);
            }
            merged += 1;
        }
        Ok(merged)
    }

    /// Look up a model entry by provider kind and model ID (case-insensitive exact or prefix match).
    pub fn find(&self, kind: ProviderKind, model_id: &str) -> Option<&ModelEntry> {
        let target_provider = kind.as_str();
        let target_id = model_id.trim().to_ascii_lowercase();
        if target_id.is_empty() {
            return None;
        }
        // Exact provider + ID match first.
        if let Some(exact) = self.models.iter().find(|m| {
            m.provider.eq_ignore_ascii_case(target_provider)
                && m.id.to_ascii_lowercase() == target_id
        }) {
            return Some(exact);
        }
        // Prefix match for dated snapshots (e.g., `claude-sonnet-4` <-> `claude-sonnet-4-20250514`, `gpt-5-mini`).
        self.models.iter().find(|m| {
            let mid = m.id.to_ascii_lowercase();
            (m.provider.eq_ignore_ascii_case(target_provider)
                || matches!(
                    kind,
                    ProviderKind::OpenAiCompatible
                        | ProviderKind::Bedrock
                        | ProviderKind::VertexAi
                        | ProviderKind::AzureOpenAi
                ))
                && (target_id.starts_with(&mid) || mid.starts_with(&target_id))
        })
    }

    /// Estimate USD cost for a turn's token usage, applying standard cache read/creation pricing.
    pub fn estimate_cost_usd(
        &self,
        kind: ProviderKind,
        model_id: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
        cache_read_tokens: u64,
        cache_creation_tokens: u64,
    ) -> Option<f64> {
        let entry = self.find(kind, model_id)?;
        let in_rate = entry.cost_per_1m_input_usd?;
        let out_rate = entry.cost_per_1m_output_usd.unwrap_or(in_rate);
        let uncached_input = if kind == ProviderKind::Anthropic {
            prompt_tokens
        } else {
            prompt_tokens.saturating_sub(cache_read_tokens)
        };
        let cache_read_multiplier = match kind {
            ProviderKind::Anthropic | ProviderKind::Bedrock => 0.10,
            ProviderKind::Gemini | ProviderKind::VertexAi => 0.25,
            _ => 0.50,
        };
        let cache_write_multiplier = match kind {
            ProviderKind::Anthropic | ProviderKind::Bedrock => 1.25,
            _ => 1.0,
        };
        let cost = (uncached_input as f64 / 1_000_000.0) * in_rate
            + (cache_read_tokens as f64 / 1_000_000.0) * (in_rate * cache_read_multiplier)
            + (cache_creation_tokens as f64 / 1_000_000.0) * (in_rate * cache_write_multiplier)
            + (completion_tokens as f64 / 1_000_000.0) * out_rate;
        Some(cost)
    }

    /// Process-wide catalogue initialized from the embedded baseline plus optional `~/.champ/models.json`.
    pub fn global() -> &'static ModelCatalogue {
        static CAT: std::sync::OnceLock<ModelCatalogue> = std::sync::OnceLock::new();
        CAT.get_or_init(|| {
            let mut cat = ModelCatalogue::embedded_baseline();
            let path = crate::config_cmd::champ_home()
                .join(".champ")
                .join("models.json");
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let _ = cat.merge_override_json(&raw);
            }
            cat
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_lookup_and_override_merge_work() {
        let mut cat = ModelCatalogue::embedded_baseline();
        let gemini = cat
            .find(ProviderKind::Gemini, "gemini-2.5-pro")
            .expect("gemini baseline entry");
        assert_eq!(gemini.context_window, 1_048_576);
        assert!(gemini.to_capabilities().supports_reasoning);

        let override_json = r#"{
            "schemaVersion": 1,
            "models": [{
                "id": "gemini-2.5-pro",
                "name": "Gemini 2.5 Pro (Enterprise)",
                "provider": "gemini",
                "contextWindow": 2097152,
                "maxOutputTokens": 65536,
                "supportsTools": true,
                "supportsStreaming": true,
                "supportsVision": true,
                "supportsReasoning": true
            }]
        }"#;
        assert_eq!(cat.merge_override_json(override_json).unwrap(), 1);
        let updated = cat.find(ProviderKind::Gemini, "gemini-2.5-pro").unwrap();
        assert_eq!(updated.context_window, 2_097_152);
    }
}
