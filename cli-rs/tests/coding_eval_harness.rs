//! Automated multi-file coding benchmark evaluation suite for cloud and local
//! models (#799).
//!
//! Deterministic PR CI tests verify:
//! 1. The 30-task multi-file catalog across Rust (10), TypeScript (10), and Python (10)
//!    covering bug fixes, multi-file refactors, and feature additions.
//! 2. Isolated workspace seeding and grader accuracy (unpatched fails, golden patch passes)
//!    across all 30 tasks.
//! 3. Structured metric schema, aggregations (`pass_at_1`, `edit_retry_rate`,
//!    `cache_hit_ratio`, `estimated_usd_cost`), and JSON round-trip serialization.
//! 4. End-to-end smoke execution of Champ's real agent loop against a local mock
//!    OpenAI-compatible SSE server for both a cloud profile (`gpt-4.1`) and a local
//!    profile (`qwen2.5-coder:14b`), generating verified JSON baseline reports.
//!
//! Opt-in live model execution (`#[ignore]`):
//! ```sh
//! CHAMP_EVAL_LIVE=1 \
//! CHAMP_EVAL_PROVIDER=openai \
//! CHAMP_EVAL_MODEL=gpt-4.1 \
//! CHAMP_EVAL_API_KEY="$OPENAI_API_KEY" \
//! CHAMP_EVAL_REPORT_PATH=target/eval-reports/gpt-4.1.json \
//! cargo test --manifest-path cli-rs/Cargo.toml --test coding_eval_harness \
//!   harness_live_coding_eval_suite -- --ignored --nocapture
//! ```

#[path = "../eval/mod.rs"]
mod eval;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::time::Instant;

use champ_cli_rs::agent::llm::{detect_capabilities, LlmEndpoint, ProviderKind};
use eval::grader::{
    apply_golden_patch, grade_workspace, run_structural_checks, seed_workspace, IsolatedWorkspace,
};
use eval::runner::{
    build_scripted_task_responses, filter_tasks, run_eval_suite, run_task_against_endpoint,
    spawn_mock_sse_server, EvalConfig,
};
use eval::types::{
    compute_cache_hit_ratio, estimate_task_cost_usd, format_unix_secs_iso8601, CostEstimateInput,
    EvalRunReport, Language, ProviderClass, TaskCategory, TaskEvalResult, REPORT_SCHEMA_VERSION,
};

#[test]
fn harness_task_catalog_has_30_multifile_tasks_across_rust_ts_python() {
    let tasks = eval::all_tasks();
    assert_eq!(tasks.len(), 30, "expected exactly 30 benchmark tasks");

    let mut ids = HashSet::new();
    let mut lang_counts: BTreeMap<Language, usize> = BTreeMap::new();
    let mut cat_counts: BTreeMap<TaskCategory, usize> = BTreeMap::new();

    for task in &tasks {
        assert!(
            ids.insert(task.id),
            "duplicate task id found: {}",
            task.id
        );
        assert!(
            !task.title.trim().is_empty(),
            "task {} must define a non-empty title",
            task.id
        );
        assert!(
            !task.prompt.trim().is_empty(),
            "task {} must define a non-empty prompt",
            task.id
        );
        assert!(
            task.files.len() >= 2,
            "task {} must be multi-file (has {} files)",
            task.id,
            task.files.len()
        );
        assert!(
            !task.golden_patch.is_empty(),
            "task {} must define a golden patch",
            task.id
        );
        *lang_counts.entry(task.language).or_insert(0) += 1;
        *cat_counts.entry(task.category).or_insert(0) += 1;
    }

    assert_eq!(lang_counts.get(&Language::Rust), Some(&10));
    assert_eq!(lang_counts.get(&Language::TypeScript), Some(&10));
    assert_eq!(lang_counts.get(&Language::Python), Some(&10));

    assert!(
        *cat_counts.get(&TaskCategory::BugFix).unwrap_or(&0) >= 9,
        "expected balanced bug_fix tasks, got {cat_counts:?}"
    );
    assert!(
        *cat_counts.get(&TaskCategory::Refactor).unwrap_or(&0) >= 9,
        "expected balanced refactor tasks, got {cat_counts:?}"
    );
    assert!(
        *cat_counts.get(&TaskCategory::Feature).unwrap_or(&0) >= 9,
        "expected balanced feature tasks, got {cat_counts:?}"
    );

    // Verify task filtering works by language, category, and explicit task id.
    assert_eq!(filter_tasks(&tasks, Some("rust")).len(), 10);
    assert_eq!(filter_tasks(&tasks, Some("typescript,python")).len(), 20);
    assert_eq!(filter_tasks(&tasks, Some("refactor")).len(), 9);
    assert_eq!(
        filter_tasks(&tasks, Some("rust_01_bug_rate_limiter,py_01_bug_interval_merge")).len(),
        2
    );
}

#[test]
fn harness_fixture_isolation_and_grader_accuracy_all_tasks() {
    let tasks = eval::all_tasks();

    // Verify two isolated workspaces never interfere with each other.
    let ws_a = IsolatedWorkspace::create("iso-a").expect("create ws_a");
    let ws_b = IsolatedWorkspace::create("iso-b").expect("create ws_b");
    assert_ne!(ws_a.path(), ws_b.path());
    seed_workspace(ws_a.path(), tasks[0].files).expect("seed ws_a");
    seed_workspace(ws_b.path(), tasks[0].files).expect("seed ws_b");
    apply_golden_patch(ws_a.path(), &tasks[0]).expect("patch ws_a");
    assert!(
        grade_workspace(ws_a.path(), &tasks[0]).passed,
        "patched ws_a should pass"
    );
    assert!(
        !grade_workspace(ws_b.path(), &tasks[0]).passed,
        "unpatched ws_b must remain isolated and fail"
    );
    drop(ws_a);
    drop(ws_b);

    // Verify every single one of the 30 tasks fails unpatched and passes golden-patched.
    for task in &tasks {
        let ws = IsolatedWorkspace::create(task.id).expect("create isolated ws");
        seed_workspace(ws.path(), task.files).expect("seed unpatched workspace");

        let unpatched_grade = grade_workspace(ws.path(), task);
        assert!(
            !unpatched_grade.passed,
            "task {} unexpectedly PASSED on unpatched workspace (backend={})",
            task.id, unpatched_grade.runtime_backend
        );
        let unpatched_structural = run_structural_checks(ws.path(), task.structural_checks);
        assert!(
            !unpatched_structural.is_empty(),
            "task {} structural fallback checks must also fail on unpatched workspace",
            task.id
        );

        apply_golden_patch(ws.path(), task).expect("apply golden patch");

        let patched_grade = grade_workspace(ws.path(), task);
        assert!(
            patched_grade.passed,
            "task {} FAILED after golden patch (backend={}): {:?}",
            task.id, patched_grade.runtime_backend, patched_grade.failures
        );
        let patched_structural = run_structural_checks(ws.path(), task.structural_checks);
        assert!(
            patched_structural.is_empty(),
            "task {} structural checks failed after golden patch: {:?}",
            task.id, patched_structural
        );
    }
}

#[test]
fn harness_metric_report_schema_and_aggregations() {
    assert_eq!(format_unix_secs_iso8601(0), "1970-01-01T00:00:00Z");
    assert_eq!(
        format_unix_secs_iso8601(1_735_689_600),
        "2025-01-01T00:00:00Z"
    );

    assert_eq!(
        ProviderClass::classify(ProviderKind::OpenAi, "https://api.openai.com"),
        ProviderClass::Cloud
    );
    assert_eq!(
        ProviderClass::classify(ProviderKind::Anthropic, "https://api.anthropic.com"),
        ProviderClass::Cloud
    );
    assert_eq!(
        ProviderClass::classify(ProviderKind::Gemini, "https://generativelanguage.googleapis.com"),
        ProviderClass::Cloud
    );
    assert_eq!(
        ProviderClass::classify(ProviderKind::Ollama, "http://127.0.0.1:11434"),
        ProviderClass::Local
    );
    assert_eq!(
        ProviderClass::classify(ProviderKind::OpenAiCompatible, "http://127.0.0.1:8080"),
        ProviderClass::Local
    );
    assert_eq!(
        ProviderClass::classify(
            ProviderKind::OpenAiCompatible,
            "https://inference.example.com"
        ),
        ProviderClass::Cloud
    );

    // Cache hit ratio accounting for both OpenAI and Anthropic conventions.
    let openai_hit = compute_cache_hit_ratio(ProviderKind::OpenAi, 1_000, 400, 0);
    assert!((openai_hit - 0.4).abs() < 1e-9);
    let anthropic_hit = compute_cache_hit_ratio(ProviderKind::Anthropic, 200, 600, 200);
    assert!((anthropic_hit - 0.6).abs() < 1e-9);

    // Cost estimation via ModelCatalogue::embedded_baseline().
    let cloud_cost = estimate_task_cost_usd(CostEstimateInput {
        provider_enum: ProviderKind::OpenAi,
        provider_kind: ProviderClass::Cloud,
        model: "gpt-4.1",
        input_tokens: 100_000,
        output_tokens: 20_000,
        cache_read_tokens: 50_000,
        cache_write_tokens: 0,
        reported_cost_usd: 0.0,
    });
    // gpt-4.1: $2/1M input (50k uncached = $0.10, 50k cached @ 0.5x = $0.05), $8/1M output (20k = $0.16) => $0.31
    assert!(
        (cloud_cost - 0.31).abs() < 1e-6,
        "unexpected gpt-4.1 cost: {cloud_cost}"
    );
    let local_cost = estimate_task_cost_usd(CostEstimateInput {
        provider_enum: ProviderKind::Ollama,
        provider_kind: ProviderClass::Local,
        model: "qwen2.5-coder:14b",
        input_tokens: 100_000,
        output_tokens: 20_000,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        reported_cost_usd: 0.0,
    });
    assert_eq!(local_cost, 0.0);

    let results = vec![
        TaskEvalResult {
            task_id: "rust_01_bug_rate_limiter".into(),
            language: Language::Rust,
            category: TaskCategory::BugFix,
            passed: true,
            stop_reason: "completed".into(),
            tool_turns: 4,
            total_tool_calls: 5,
            edit_tool_calls: 4,
            edit_tool_failures: 1,
            edit_retry_rate: 0.25,
            duration_ms: 120,
            input_tokens: 4_000,
            output_tokens: 500,
            cache_read_tokens: 2_000,
            cache_write_tokens: 0,
            cache_hit_ratio: 0.5,
            estimated_usd_cost: 0.01,
            runtime_verified: true,
            runtime_backend: "rustc".into(),
            failure_reasons: vec![],
        },
        TaskEvalResult {
            task_id: "py_01_bug_interval_merge".into(),
            language: Language::Python,
            category: TaskCategory::BugFix,
            passed: false,
            stop_reason: "completed".into(),
            tool_turns: 6,
            total_tool_calls: 8,
            edit_tool_calls: 4,
            edit_tool_failures: 1,
            edit_retry_rate: 0.25,
            duration_ms: 200,
            input_tokens: 6_000,
            output_tokens: 1_000,
            cache_read_tokens: 3_000,
            cache_write_tokens: 0,
            cache_hit_ratio: 0.5,
            estimated_usd_cost: 0.02,
            runtime_verified: true,
            runtime_backend: "python3".into(),
            failure_reasons: vec!["assertion failed".into()],
        },
    ];

    let report = EvalRunReport::from_results(
        "gpt-4.1",
        ProviderKind::OpenAi,
        ProviderClass::Cloud,
        350,
        results,
    );
    assert_eq!(report.schema_version, REPORT_SCHEMA_VERSION);
    assert_eq!(report.total_tasks, 2);
    assert_eq!(report.passed_tasks, 1);
    assert!((report.pass_at_1 - 0.5).abs() < 1e-9);
    assert_eq!(report.edit_tool_calls, 8);
    assert_eq!(report.edit_tool_failures, 2);
    assert!((report.edit_retry_rate - 0.25).abs() < 1e-9);
    assert!((report.avg_tool_turns - 5.0).abs() < 1e-9);
    assert_eq!(report.input_tokens, 10_000);
    assert_eq!(report.output_tokens, 1_500);
    assert_eq!(report.cache_read_tokens, 5_000);
    assert!((report.cache_hit_ratio - 0.5).abs() < 1e-9);
    assert!((report.estimated_usd_cost - 0.03).abs() < 1e-9);
    assert_eq!(report.by_language["rust"].passed_tasks, 1);
    assert_eq!(report.by_language["python"].passed_tasks, 0);
    assert_eq!(report.by_category["bug_fix"].total_tasks, 2);

    // JSON round-trip and disk write verification.
    let tmp = IsolatedWorkspace::create("report-json").expect("create report temp dir");
    let out_path = tmp.path().join("nested/baseline.json");
    report.write_to_path(&out_path).expect("write report json");
    let raw = fs::read_to_string(&out_path).expect("read written report");
    let decoded: EvalRunReport = serde_json::from_str(&raw).expect("deserialize EvalRunReport");
    assert_eq!(decoded.model, "gpt-4.1");
    assert_eq!(decoded.provider_kind, ProviderClass::Cloud);
    assert_eq!(decoded.total_tasks, 2);
    assert_eq!(decoded.passed_tasks, 1);
    assert!((decoded.estimated_usd_cost - 0.03).abs() < 1e-9);
}

#[tokio::test]
async fn harness_smoke_run_generates_verified_cloud_and_local_baseline_reports() {
    let all = eval::all_tasks();
    // Representative 3-language multi-file smoke subset (Rust + TypeScript + Python).
    let smoke_tasks = filter_tasks(
        &all,
        Some("rust_01_bug_rate_limiter,ts_01_bug_pagination_cursor,py_01_bug_interval_merge"),
    );
    assert_eq!(smoke_tasks.len(), 3);

    let report_dir = IsolatedWorkspace::create("smoke-reports").expect("create report dir");

    // 1. Cloud profile baseline smoke run (OpenAI gpt-4.1 with prompt caching + simulated edit retry).
    let cloud_started = Instant::now();
    let mut cloud_results = Vec::new();
    for (idx, task) in smoke_tasks.iter().enumerate() {
        let scripted = build_scripted_task_responses(task, idx == 0, 600);
        let (base_url, handle) = spawn_mock_sse_server(scripted);
        let ep = LlmEndpoint {
            id: "smoke-cloud".into(),
            name: "Smoke Cloud OpenAI".into(),
            kind: ProviderKind::OpenAi,
            base_url,
            model: "gpt-4.1".into(),
            api_key: Some("test-smoke-key".into()),
            capabilities: detect_capabilities(ProviderKind::OpenAi, "gpt-4.1", None),
        };
        let res = run_task_against_endpoint(task, &ep, ProviderClass::Cloud, None).await;
        let _ = handle.join();
        assert!(
            res.passed,
            "cloud smoke task {} failed: {:?}",
            task.id, res.failure_reasons
        );
        cloud_results.push(res);
    }
    let cloud_report = EvalRunReport::from_results(
        "gpt-4.1",
        ProviderKind::OpenAi,
        ProviderClass::Cloud,
        cloud_started.elapsed().as_millis() as u64,
        cloud_results,
    );
    let cloud_path = report_dir.path().join("cloud-gpt-4.1-baseline.json");
    cloud_report
        .write_to_path(&cloud_path)
        .expect("write cloud baseline report");

    let cloud_decoded: EvalRunReport =
        serde_json::from_str(&fs::read_to_string(&cloud_path).unwrap())
            .expect("parse cloud baseline json");
    assert_eq!(cloud_decoded.provider_kind, ProviderClass::Cloud);
    assert_eq!(cloud_decoded.model, "gpt-4.1");
    assert_eq!(cloud_decoded.total_tasks, 3);
    assert_eq!(cloud_decoded.passed_tasks, 3);
    assert!((cloud_decoded.pass_at_1 - 1.0).abs() < 1e-9);
    assert!(cloud_decoded.edit_tool_calls >= 6);
    assert_eq!(cloud_decoded.edit_tool_failures, 1);
    assert!(cloud_decoded.edit_retry_rate > 0.0);
    assert!(cloud_decoded.avg_tool_turns > 0.0);
    assert!(cloud_decoded.input_tokens > 0);
    assert!(cloud_decoded.output_tokens > 0);
    assert!(cloud_decoded.cache_read_tokens > 0);
    assert!(cloud_decoded.cache_hit_ratio > 0.0);
    assert!(
        cloud_decoded.estimated_usd_cost > 0.0,
        "cloud gpt-4.1 run must report non-zero estimated_usd_cost"
    );

    // 2. Local profile baseline smoke run (Ollama qwen2.5-coder:14b, $0.00 cost).
    let local_started = Instant::now();
    let mut local_results = Vec::new();
    for task in &smoke_tasks {
        let scripted = build_scripted_task_responses(task, false, 0);
        let (base_url, handle) = spawn_mock_sse_server(scripted);
        let ep = LlmEndpoint {
            id: "smoke-local".into(),
            name: "Smoke Local Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url,
            model: "qwen2.5-coder:14b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "qwen2.5-coder:14b", None),
        };
        let res = run_task_against_endpoint(task, &ep, ProviderClass::Local, None).await;
        let _ = handle.join();
        assert!(
            res.passed,
            "local smoke task {} failed: {:?}",
            task.id, res.failure_reasons
        );
        local_results.push(res);
    }
    let local_report = EvalRunReport::from_results(
        "qwen2.5-coder:14b",
        ProviderKind::Ollama,
        ProviderClass::Local,
        local_started.elapsed().as_millis() as u64,
        local_results,
    );
    let local_path = report_dir.path().join("local-qwen2.5-coder-baseline.json");
    local_report
        .write_to_path(&local_path)
        .expect("write local baseline report");

    let local_decoded: EvalRunReport =
        serde_json::from_str(&fs::read_to_string(&local_path).unwrap())
            .expect("parse local baseline json");
    assert_eq!(local_decoded.provider_kind, ProviderClass::Local);
    assert_eq!(local_decoded.model, "qwen2.5-coder:14b");
    assert_eq!(local_decoded.total_tasks, 3);
    assert_eq!(local_decoded.passed_tasks, 3);
    assert!((local_decoded.pass_at_1 - 1.0).abs() < 1e-9);
    assert!(local_decoded.edit_tool_calls >= 6);
    assert_eq!(local_decoded.edit_tool_failures, 0);
    assert_eq!(local_decoded.edit_retry_rate, 0.0);
    assert_eq!(local_decoded.estimated_usd_cost, 0.0);
}

/// Opt-in live evaluation against any cloud (OpenAI/Anthropic/Gemini) or local
/// (Ollama/OpenAI-compatible) endpoint configured via `CHAMP_EVAL_*` env vars.
#[tokio::test]
#[ignore = "opt-in live model benchmark; set CHAMP_EVAL_LIVE=1 and CHAMP_EVAL_* env vars"]
async fn harness_live_coding_eval_suite() {
    let config = EvalConfig::from_env();
    assert!(
        config.live,
        "set CHAMP_EVAL_LIVE=1 to execute live coding benchmarks"
    );

    let all = eval::all_tasks();
    let selected = filter_tasks(&all, config.task_filter.as_deref());
    assert!(
        !selected.is_empty(),
        "CHAMP_EVAL_TASKS={:?} matched 0 tasks",
        config.task_filter
    );

    let report = run_eval_suite(&selected, &config)
        .await
        .expect("run live coding eval suite");

    eprintln!(
        "coding-eval complete: model={} provider={} ({}) pass@1={:.1}% ({}/{}) edit_retry_rate={:.2} avg_turns={:.2} cache_hit={:.1}% cost=${:.4} report={}",
        report.model,
        report.provider,
        report.provider_kind,
        report.pass_at_1 * 100.0,
        report.passed_tasks,
        report.total_tasks,
        report.edit_retry_rate,
        report.avg_tool_turns,
        report.cache_hit_ratio * 100.0,
        report.estimated_usd_cost,
        config.report_path.display()
    );
}
