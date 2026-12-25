//! Native Rust task-aware SmartRouter.
//!
//! Classifies user prompts into task intents, scores configured provider/model
//! candidates by capability fit, preference (`quality | balanced | fast`), cloud
//! boundary policy, and health/latency, and produces a ranked failover plan.

use serde::{Deserialize, Serialize};

use crate::agent::providers::{ModelCapabilities, ProviderKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskIntent {
    Architecture,
    Coding,
    Review,
    QuickEdit,
    Search,
    Summarization,
}

impl TaskIntent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Architecture => "architecture",
            Self::Coding => "coding",
            Self::Review => "review",
            Self::QuickEdit => "quick_edit",
            Self::Search => "search",
            Self::Summarization => "summarization",
        }
    }

    pub fn prefers_reasoning(self) -> bool {
        matches!(self, Self::Architecture | Self::Review)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoutingPreference {
    Quality,
    #[default]
    Balanced,
    Fast,
}

#[derive(Debug, Clone)]
pub struct CandidateModel {
    pub endpoint_id: String,
    pub provider: ProviderKind,
    pub model: String,
    pub is_cloud: bool,
    pub healthy: bool,
    pub latency_ms: Option<u64>,
    pub capabilities: ModelCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingPlan {
    pub intent: TaskIntent,
    pub ranked_endpoint_ids: Vec<String>,
    pub primary_model: String,
    pub reason: String,
}

/// Deterministic, fast intent classifier based on prompt semantics.
pub fn classify_intent(prompt: &str) -> TaskIntent {
    let lower = prompt.to_ascii_lowercase();
    if lower.contains("architect")
        || lower.contains("design")
        || lower.contains("rfc")
        || lower.contains("plan")
    {
        TaskIntent::Architecture
    } else if lower.contains("review") || lower.contains("audit") || lower.contains("security") {
        TaskIntent::Review
    } else if lower.contains("summarize") || lower.contains("explain") || lower.contains("tldr") {
        TaskIntent::Summarization
    } else if lower.contains("find ") || lower.contains("where is") || lower.contains("search ") {
        TaskIntent::Search
    } else if lower.len() < 80
        && (lower.contains("rename") || lower.contains("typo") || lower.contains("format"))
    {
        TaskIntent::QuickEdit
    } else {
        TaskIntent::Coding
    }
}

/// Score and rank candidates respecting cloud opt-in policy, tool requirements,
/// preference mode, and health/latency.
pub fn build_routing_plan(
    prompt: &str,
    candidates: &[CandidateModel],
    preference: RoutingPreference,
    allow_cloud: bool,
    require_tools: bool,
) -> Result<RoutingPlan, String> {
    let intent = classify_intent(prompt);
    let mut scored: Vec<(i64, &CandidateModel)> = candidates
        .iter()
        .filter(|c| allow_cloud || !c.is_cloud)
        .filter(|c| !require_tools || c.capabilities.supports_tools)
        .map(|c| (score_candidate(c, intent, preference), c))
        .collect();

    if scored.is_empty() {
        return Err(
            "no eligible model candidates match current routing policy/capabilities".into(),
        );
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.endpoint_id.cmp(&b.1.endpoint_id))
    });

    let top = scored[0].1;
    let reason = format!(
        "intent={}, pref={:?}, cloud_allowed={}, selected={}/{} (score={})",
        intent.as_str(),
        preference,
        allow_cloud,
        top.provider.as_str(),
        top.model,
        scored[0].0
    );

    Ok(RoutingPlan {
        intent,
        ranked_endpoint_ids: scored.iter().map(|(_, c)| c.endpoint_id.clone()).collect(),
        primary_model: top.model.clone(),
        reason,
    })
}

fn score_candidate(c: &CandidateModel, intent: TaskIntent, pref: RoutingPreference) -> i64 {
    let mut score: i64 = 0;
    if c.healthy {
        score += 1_000;
    }
    if c.capabilities.supports_tools {
        score += 200;
    }
    if intent.prefers_reasoning() && c.capabilities.supports_reasoning {
        score += 350;
    }
    match pref {
        RoutingPreference::Quality => {
            score += (c.capabilities.context_window.min(1_000_000) / 4_000) as i64;
            if c.capabilities.supports_reasoning {
                score += 250;
            }
        }
        RoutingPreference::Fast => {
            if let Some(ms) = c.latency_ms {
                score -= (ms.min(10_000) / 10) as i64;
            }
            if !c.is_cloud {
                score += 150;
            }
        }
        RoutingPreference::Balanced => {
            score += (c.capabilities.context_window.min(256_000) / 4_000) as i64;
            if let Some(ms) = c.latency_ms {
                score -= (ms.min(5_000) / 25) as i64;
            }
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_candidates() -> Vec<CandidateModel> {
        vec![
            CandidateModel {
                endpoint_id: "local-qwen".into(),
                provider: ProviderKind::Ollama,
                model: "qwen2.5-coder:32b".into(),
                is_cloud: false,
                healthy: true,
                latency_ms: Some(40),
                capabilities: ModelCapabilities {
                    context_window: 32_768,
                    max_output_tokens: 8_192,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: false,
                    supports_reasoning: false,
                },
            },
            CandidateModel {
                endpoint_id: "cloud-claude".into(),
                provider: ProviderKind::Anthropic,
                model: "claude-sonnet-4-20250514".into(),
                is_cloud: true,
                healthy: true,
                latency_ms: Some(450),
                capabilities: ModelCapabilities {
                    context_window: 200_000,
                    max_output_tokens: 16_384,
                    supports_tools: true,
                    supports_streaming: true,
                    supports_vision: true,
                    supports_reasoning: true,
                },
            },
        ]
    }

    #[test]
    fn enforces_local_only_cloud_boundary() {
        let plan = build_routing_plan(
            "Design a distributed consensus architecture",
            &sample_candidates(),
            RoutingPreference::Quality,
            false,
            true,
        )
        .unwrap();
        assert_eq!(plan.intent, TaskIntent::Architecture);
        assert_eq!(plan.ranked_endpoint_ids, vec!["local-qwen"]);
    }

    #[test]
    fn picks_reasoning_cloud_model_for_architecture_when_allowed() {
        let plan = build_routing_plan(
            "Design a distributed consensus architecture",
            &sample_candidates(),
            RoutingPreference::Quality,
            true,
            true,
        )
        .unwrap();
        assert_eq!(plan.ranked_endpoint_ids[0], "cloud-claude");
        assert_eq!(plan.ranked_endpoint_ids[1], "local-qwen");
    }

    #[test]
    fn picks_fast_local_model_for_fast_preference() {
        let plan = build_routing_plan(
            "rename foo to bar",
            &sample_candidates(),
            RoutingPreference::Fast,
            true,
            true,
        )
        .unwrap();
        assert_eq!(plan.intent, TaskIntent::QuickEdit);
        assert_eq!(plan.ranked_endpoint_ids[0], "local-qwen");
    }
}
