//! Core data structures, metric aggregations, cost estimation, and JSON report
//! serialization for Champ's multi-file coding evaluation harness (#799).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use champ_cli_rs::agent::llm::ProviderKind;
use champ_cli_rs::providers::catalogue::ModelCatalogue;
use serde::{Deserialize, Serialize};

pub const REPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Rust,
    TypeScript,
    Python,
}

impl Language {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskCategory {
    BugFix,
    Refactor,
    Feature,
}

impl TaskCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BugFix => "bug_fix",
            Self::Refactor => "refactor",
            Self::Feature => "feature",
        }
    }
}

impl fmt::Display for TaskCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderClass {
    Cloud,
    Local,
}

impl ProviderClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Local => "local",
        }
    }

    /// Classify a provider + endpoint URL as `cloud` or `local`.
    pub fn classify(kind: ProviderKind, base_url: &str) -> Self {
        match kind {
            ProviderKind::Ollama | ProviderKind::Vllm | ProviderKind::LlamaCpp => Self::Local,
            ProviderKind::OpenAi
            | ProviderKind::Anthropic
            | ProviderKind::Gemini
            | ProviderKind::Bedrock
            | ProviderKind::VertexAi
            | ProviderKind::AzureOpenAi => Self::Cloud,
            ProviderKind::OpenAiCompatible => {
                let lower = base_url.to_ascii_lowercase();
                if lower.contains("127.0.0.1")
                    || lower.contains("localhost")
                    || lower.contains("[::1]")
                    || lower.contains("0.0.0.0")
                {
                    Self::Local
                } else {
                    Self::Cloud
                }
            }
        }
    }
}

impl fmt::Display for ProviderClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WorkspaceFile {
    pub path: &'static str,
    pub content: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub enum StructuralCheck {
    Exists(&'static str),
    Contains {
        path: &'static str,
        needle: &'static str,
    },
    NotContains {
        path: &'static str,
        needle: &'static str,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum RuntimeGrader {
    RustLib {
        entry_file: &'static str,
        crate_name: &'static str,
        test_harness: &'static str,
    },
    TypeScriptNode {
        test_file: &'static str,
        test_script: &'static str,
    },
    PythonUnittest {
        test_file: &'static str,
        test_script: &'static str,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct EvalTask {
    pub id: &'static str,
    pub title: &'static str,
    pub language: Language,
    pub category: TaskCategory,
    pub prompt: &'static str,
    pub files: &'static [WorkspaceFile],
    pub golden_patch: &'static [WorkspaceFile],
    pub structural_checks: &'static [StructuralCheck],
    pub runtime_grader: RuntimeGrader,
    pub max_turns: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GradeResult {
    pub passed: bool,
    pub runtime_executed: bool,
    pub runtime_backend: String,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEvalResult {
    pub task_id: String,
    pub language: Language,
    pub category: TaskCategory,
    pub passed: bool,
    pub stop_reason: String,
    pub tool_turns: u32,
    pub total_tool_calls: u32,
    pub edit_tool_calls: u32,
    pub edit_tool_failures: u32,
    pub edit_retry_rate: f64,
    pub duration_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_hit_ratio: f64,
    pub estimated_usd_cost: f64,
    pub runtime_verified: bool,
    pub runtime_backend: String,
    pub failure_reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BucketSummary {
    pub total_tasks: usize,
    pub passed_tasks: usize,
    pub pass_at_1: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalRunReport {
    pub schema_version: u32,
    pub model: String,
    pub provider: String,
    pub provider_kind: ProviderClass,
    pub timestamp_utc: String,
    pub total_tasks: usize,
    pub passed_tasks: usize,
    pub pass_at_1: f64,
    pub edit_tool_calls: u32,
    pub edit_tool_failures: u32,
    pub edit_retry_rate: f64,
    pub avg_tool_turns: f64,
    pub total_wall_clock_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_hit_ratio: f64,
    pub estimated_usd_cost: f64,
    pub by_language: BTreeMap<String, BucketSummary>,
    pub by_category: BTreeMap<String, BucketSummary>,
    pub tasks: Vec<TaskEvalResult>,
}

impl EvalRunReport {
    /// Aggregate task-level results into a complete [`EvalRunReport`].
    pub fn from_results(
        model: impl Into<String>,
        provider_enum: ProviderKind,
        provider_kind: ProviderClass,
        total_wall_clock_ms: u64,
        tasks: Vec<TaskEvalResult>,
    ) -> Self {
        let model = model.into();
        let total_tasks = tasks.len();
        let passed_tasks = tasks.iter().filter(|t| t.passed).count();
        let pass_at_1 = ratio(passed_tasks as f64, total_tasks as f64);

        let edit_tool_calls: u32 = tasks.iter().map(|t| t.edit_tool_calls).sum();
        let edit_tool_failures: u32 = tasks.iter().map(|t| t.edit_tool_failures).sum();
        let edit_retry_rate = ratio(edit_tool_failures as f64, edit_tool_calls as f64);

        let total_tool_turns: u64 = tasks.iter().map(|t| u64::from(t.tool_turns)).sum();
        let avg_tool_turns = ratio(total_tool_turns as f64, total_tasks as f64);

        let input_tokens: u64 = tasks.iter().map(|t| t.input_tokens).sum();
        let output_tokens: u64 = tasks.iter().map(|t| t.output_tokens).sum();
        let cache_read_tokens: u64 = tasks.iter().map(|t| t.cache_read_tokens).sum();
        let cache_write_tokens: u64 = tasks.iter().map(|t| t.cache_write_tokens).sum();
        let cache_hit_ratio = compute_cache_hit_ratio(
            provider_enum,
            input_tokens,
            cache_read_tokens,
            cache_write_tokens,
        );

        let estimated_usd_cost: f64 = tasks.iter().map(|t| t.estimated_usd_cost).sum();

        let mut by_language: BTreeMap<String, BucketSummary> = BTreeMap::new();
        let mut by_category: BTreeMap<String, BucketSummary> = BTreeMap::new();

        for task in &tasks {
            let lang_entry = by_language
                .entry(task.language.as_str().to_string())
                .or_insert(BucketSummary {
                    total_tasks: 0,
                    passed_tasks: 0,
                    pass_at_1: 0.0,
                });
            lang_entry.total_tasks += 1;
            if task.passed {
                lang_entry.passed_tasks += 1;
            }

            let cat_entry = by_category
                .entry(task.category.as_str().to_string())
                .or_insert(BucketSummary {
                    total_tasks: 0,
                    passed_tasks: 0,
                    pass_at_1: 0.0,
                });
            cat_entry.total_tasks += 1;
            if task.passed {
                cat_entry.passed_tasks += 1;
            }
        }

        for bucket in by_language.values_mut() {
            bucket.pass_at_1 = ratio(bucket.passed_tasks as f64, bucket.total_tasks as f64);
        }
        for bucket in by_category.values_mut() {
            bucket.pass_at_1 = ratio(bucket.passed_tasks as f64, bucket.total_tasks as f64);
        }

        Self {
            schema_version: REPORT_SCHEMA_VERSION,
            model,
            provider: provider_enum.as_str().to_string(),
            provider_kind,
            timestamp_utc: utc_timestamp_iso8601(),
            total_tasks,
            passed_tasks,
            pass_at_1,
            edit_tool_calls,
            edit_tool_failures,
            edit_retry_rate,
            avg_tool_turns,
            total_wall_clock_ms,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cache_hit_ratio,
            estimated_usd_cost,
            by_language,
            by_category,
            tasks,
        }
    }

    pub fn to_pretty_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| format!("serialize EvalRunReport: {e}"))
    }

    pub fn write_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create report dir {}: {e}", parent.display()))?;
            }
        }
        let body = self.to_pretty_json()?;
        std::fs::write(path, body)
            .map_err(|e| format!("write report {}: {e}", path.display()))
    }
}

pub fn ratio(numerator: f64, denominator: f64) -> f64 {
    if denominator <= 0.0 {
        0.0
    } else {
        numerator / denominator
    }
}

/// Compute prompt cache hit ratio in `[0.0, 1.0]` respecting Anthropic vs OpenAI/Gemini accounting.
pub fn compute_cache_hit_ratio(
    kind: ProviderKind,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> f64 {
    let denom = if matches!(kind, ProviderKind::Anthropic | ProviderKind::Bedrock) {
        input_tokens
            .saturating_add(cache_read_tokens)
            .saturating_add(cache_write_tokens)
    } else {
        input_tokens.max(cache_read_tokens)
    };
    ratio(cache_read_tokens as f64, denom as f64).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy)]
pub struct CostEstimateInput<'a> {
    pub provider_enum: ProviderKind,
    pub provider_kind: ProviderClass,
    pub model: &'a str,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reported_cost_usd: f64,
}

/// Estimate USD cost for a task using `ModelCatalogue::embedded_baseline()`.
///
/// Local models always report `$0.0`. Cloud models use catalogue pricing with cache
/// read/write multipliers, falling back to any provider-reported cost when present.
pub fn estimate_task_cost_usd(input: CostEstimateInput<'_>) -> f64 {
    if input.provider_kind == ProviderClass::Local {
        return 0.0;
    }
    let baseline = ModelCatalogue::embedded_baseline();
    if let Some(cost) = baseline.estimate_cost_usd(
        input.provider_enum,
        input.model,
        input.input_tokens,
        input.output_tokens,
        input.cache_read_tokens,
        input.cache_write_tokens,
    ) {
        return cost;
    }
    // Also check OpenAiCompatible fallback lookup across embedded cloud models.
    if let Some(cost) = baseline.estimate_cost_usd(
        ProviderKind::OpenAiCompatible,
        input.model,
        input.input_tokens,
        input.output_tokens,
        input.cache_read_tokens,
        input.cache_write_tokens,
    ) {
        return cost;
    }
    input.reported_cost_usd.max(0.0)
}

/// Default report output path under `target/eval-reports/` when `CHAMP_EVAL_REPORT_PATH` is unset.
pub fn default_report_path(provider: &str, model: &str) -> PathBuf {
    let sanitized_model: String = model
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let sanitized_provider: String = provider
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("eval-reports")
        .join(format!("coding-eval-{sanitized_provider}-{sanitized_model}.json"))
}

/// Format the current UTC wall-clock instant as ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`)
/// without introducing external date/time dependencies.
pub fn utc_timestamp_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_iso8601(secs)
}

pub fn format_unix_secs_iso8601(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}
