use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use champ_cli_rs::agent::compaction::compact_messages;
use champ_cli_rs::agent::jobs::{build_shell_command, JobManager};
use champ_cli_rs::agent::llm::{build_anthropic_request, build_gemini_request};
use champ_cli_rs::agent::providers::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::tools::execute_inner;
use champ_cli_rs::config_cmd::{run_config, ConfigCommand};
use champ_cli_rs::doctor_cmd::{check_openssh_meets_min, parse_openssh_version, run_doctor};
use champ_cli_rs::index_cmd::{scan_workspace_metadata, DEFAULT_IGNORE_PATTERNS};
use champ_cli_rs::index_search::codebase_search;
use champ_cli_rs::security::TEST_ENV_LOCK;
use champ_cli_rs::session::sessions_dir;
use champ_cli_rs::session_log::{
    append_agent_turn, append_checkpoint, create_file_checkpoint, load_file_checkpoints,
    restore_file_checkpoint, truncate_session_to_turn_count,
};
use champ_cli_rs::skills::load_cli_skills;
use champ_cli_rs::USAGE;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::service::service_fn;
use hyper::{Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::TcpListener;

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "champ-r2-parity-{prefix}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn offline_endpoint() -> LlmEndpoint {
    LlmEndpoint {
        id: "test".into(),
        name: "test".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:9".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    }
}

#[tokio::test]
async fn compaction_single_turn_and_short_explicit_compact_preserve_provider_roles() {
    let mut ep = offline_endpoint();
    ep.capabilities.context_window = 4_000;

    let mut single_turn = vec![
        json!({"role": "system", "content": "sys"}),
        json!({"role": "user", "content": "audit the auth handler"}),
    ];
    for i in 0..45 {
        single_turn.push(json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": format!("call_{i}"),
                "type": "function",
                "function": {"name": "read_file", "arguments": "{}"}
            }]
        }));
        single_turn.push(json!({
            "role": "tool",
            "tool_call_id": format!("call_{i}"),
            "content": "data\n".repeat(80)
        }));
    }
    let report = compact_messages(&ep, &mut single_turn, None, None, false).await;
    assert!(report.compacted);
    let first_non_sys = single_turn
        .iter()
        .find(|m| m.get("role").and_then(|r| r.as_str()) != Some("system"))
        .unwrap();
    assert_eq!(first_non_sys["role"], "user");

    let anth = build_anthropic_request(&ep, &single_turn, &[], false);
    assert_eq!(anth["messages"][0]["role"], "user");
    let gem = build_gemini_request(&ep, &single_turn, &[]);
    assert_eq!(gem["contents"][0]["role"], "user");

    // Explicit compact(true) on short <= 8 message conversation must compact instead of no-oping.
    let mut short_msgs = vec![
        json!({"role": "system", "content": "sys"}),
        json!({"role": "user", "content": "turn 1"}),
        json!({"role": "assistant", "content": "reply 1"}),
        json!({"role": "user", "content": "turn 2"}),
        json!({"role": "assistant", "content": "reply 2"}),
    ];
    let short_rep = compact_messages(&ep, &mut short_msgs, None, None, true).await;
    assert!(short_rep.compacted);
    assert_eq!(short_rep.dropped_count, 2);
}

#[test]
fn session_log_turn_truncation_and_binary_file_checkpoints() {
    let ws = temp_dir("slog");
    append_agent_turn(&ws, Some("s1"), "m", "q1", "a1").unwrap();
    append_checkpoint(&ws, "s1", "cp1", "turn 1").unwrap();
    append_agent_turn(&ws, Some("s1"), "m", "q2", "a2").unwrap();
    append_checkpoint(&ws, "s1", "cp2", "turn 2").unwrap();

    // Keep 1 turn -> turn 2 and cp2 must be truncated cleanly.
    truncate_session_to_turn_count(&ws, "s1", 1).unwrap();
    let jsonl = fs::read_to_string(sessions_dir(&ws).join("s1.jsonl")).unwrap();
    assert!(jsonl.contains("\"q1\""));
    assert!(jsonl.contains("\"cp1\""));
    assert!(!jsonl.contains("\"q2\""));
    assert!(!jsonl.contains("\"cp2\""));

    // Binary file backup and restore
    let raw_bin = vec![0xffu8, 0x00, 0xfe, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a];
    fs::write(ws.join("logo.png"), &raw_bin).unwrap();
    let cp_id = create_file_checkpoint(&ws, "s1", &["logo.png".into()]).unwrap();
    fs::write(ws.join("logo.png"), b"overwritten-text").unwrap();
    let restored = restore_file_checkpoint(&ws, "s1", Some(&cp_id)).unwrap();
    assert_eq!(restored, vec!["logo.png"]);
    assert_eq!(fs::read(ws.join("logo.png")).unwrap(), raw_bin);

    // Symlinked workspace root restore (e.g. /tmp -> /private/tmp on macOS) must succeed,
    // and symlinked checkpoint store files must be rejected.
    #[cfg(unix)]
    {
        let link_ws = temp_dir("slog-link-parent").join("ws-symlink");
        std::os::unix::fs::symlink(&ws, &link_ws).unwrap();
        fs::write(ws.join("logo.png"), b"clobbered-via-link").unwrap();
        let restored_via_link = restore_file_checkpoint(&link_ws, "s1", Some(&cp_id)).unwrap();
        assert_eq!(restored_via_link, vec!["logo.png"]);
        assert_eq!(fs::read(ws.join("logo.png")).unwrap(), raw_bin);
        let _ = fs::remove_dir_all(link_ws.parent().unwrap());

        let outside = temp_dir("slog-outside").join("evil.json");
        fs::write(&outside, "[]").unwrap();
        let sym_cp = ws.join(".champ/checkpoints/s_sym.json");
        std::os::unix::fs::symlink(&outside, &sym_cp).unwrap();
        let err = load_file_checkpoints(&ws, "s_sym").unwrap_err();
        assert!(err.contains("symlinked checkpoint store"));
        let _ = fs::remove_dir_all(outside.parent().unwrap());
    }

    // Corrupt checkpoint store returns Err instead of silently returning empty.
    fs::write(ws.join(".champ/checkpoints/s_bad.json"), "{not-json").unwrap();
    assert!(load_file_checkpoints(&ws, "s_bad").is_err());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn jobs_workspace_scoping_prevents_cross_workspace_idor_and_enforces_bwrap() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
    std::env::remove_var("CHAMP_BWRAP_BIN");
    let ws_a = temp_dir("ws-a");
    let ws_b = temp_dir("ws-b");

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let snap = JobManager::global()
            .start(&ws_a, "echo secret-a && sleep 5")
            .await
            .unwrap();

        let mut pending = Vec::new();
        // Cross-workspace read/kill via tools must be rejected!
        let read_err = execute_inner(
            &ws_b,
            "read_terminal_job",
            &json!({ "jobId": snap.id }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(read_err.contains("unknown background job"));

        let kill_err = execute_inner(
            &ws_b,
            "kill_terminal_job",
            &json!({ "jobId": snap.id }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(kill_err.contains("unknown background job"));

        // Same-workspace read/kill succeeds and records "killed".
        let ok_kill = execute_inner(
            &ws_a,
            "kill_terminal_job",
            &json!({ "jobId": snap.id }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(ok_kill.contains(&snap.id));
        let kill_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let final_snap = loop {
            let (s, _) = JobManager::global()
                .read_in_workspace(&ws_a, &snap.id, None, None)
                .unwrap();
            if s.status == "killed" || std::time::Instant::now() >= kill_deadline {
                break s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        };
        assert_eq!(final_snap.status, "killed");

        // Natural exit pruning keeps completed jobs bounded <= 100.
        std::env::set_var("CHAMP_MAX_ACTIVE_JOBS", "32");
        let mgr = Arc::new(JobManager::new());
        for i in 0..105 {
            while let Err(e) = mgr.start(&ws_a, &format!("echo job-{i}")).await {
                assert!(
                    e.contains("too many active background jobs"),
                    "unexpected start failure: {e}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
        std::env::remove_var("CHAMP_MAX_ACTIVE_JOBS");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let running = mgr
                .list(Some(&ws_a))
                .into_iter()
                .any(|j| j.status == "running");
            if !running || std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(
            !mgr.list(Some(&ws_a)).iter().any(|j| j.status == "running"),
            "all 105 short jobs should have completed within 3s"
        );
        assert_eq!(mgr.list(Some(&ws_a)).len(), 100);
    });

    // Fail-closed isolation check when CHAMP_REQUIRE_OS_ISOLATION=1 and sandbox binary is missing.
    std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "1");
    std::env::set_var("CHAMP_BWRAP_BIN", "/nonexistent/champ-missing-bwrap");
    std::env::set_var(
        "CHAMP_SANDBOX_EXEC_BIN",
        "/nonexistent/champ-missing-sandbox-exec",
    );
    let err = build_shell_command(&ws_a, "echo unsafe").unwrap_err();
    assert!(err.contains("failing closed"));
    std::env::remove_var("CHAMP_SANDBOX_EXEC_BIN");
    std::env::remove_var("CHAMP_BWRAP_BIN");
    std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");

    let _ = fs::remove_dir_all(&ws_a);
    let _ = fs::remove_dir_all(&ws_b);
}

#[tokio::test]
async fn tools_reject_empty_old_string_bound_read_file_and_format_grep_context() {
    let ws = temp_dir("tools");
    fs::write(ws.join("sample.txt"), "alpha\nbeta MATCH\ngamma\ndelta\n").unwrap();
    let mut pending = Vec::new();

    // 1. Empty old_string rejected cleanly without mutating file
    let err_edit = execute_inner(
        &ws,
        "edit_file",
        &json!({ "path": "sample.txt", "old_string": "", "new_string": "BOOM" }),
        true,
        &mut pending,
        None,
    )
    .await
    .unwrap_err();
    assert!(err_edit.contains("empty"));
    assert_eq!(
        fs::read_to_string(ws.join("sample.txt")).unwrap(),
        "alpha\nbeta MATCH\ngamma\ndelta\n"
    );

    let err_hunk = execute_inner(
        &ws,
        "apply_hunks",
        &json!({
            "path": "sample.txt",
            "hunks": [{ "old_string": "", "new_string": "BOOM" }]
        }),
        true,
        &mut pending,
        None,
    )
    .await
    .unwrap_err();
    assert!(err_hunk.contains("empty"));

    // 2. read_file bounds large files cleanly (both full and ranged)
    let big_line = "x".repeat(200) + "\n";
    let mut big_body = String::new();
    for i in 0..600 {
        big_body.push_str(&format!("{i:04}:{big_line}"));
    }
    fs::write(ws.join("big.log"), &big_body).unwrap();
    let full_read = execute_inner(
        &ws,
        "read_file",
        &json!({ "path": "big.log" }),
        true,
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(full_read.starts_with("(truncated "));
    assert!(full_read.len() <= 64 * 1024 + 64);

    let ranged_read = execute_inner(
        &ws,
        "read_file",
        &json!({ "path": "big.log", "start_line": 2, "end_line": 3 }),
        true,
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(ranged_read.contains("2: 0001:"));
    assert!(ranged_read.contains("3: 0002:"));
    assert!(!ranged_read.contains("4: 0003:"));

    // 3. grep_search context line separators (- vs :)
    let grep_out = execute_inner(
        &ws,
        "grep_search",
        &json!({ "pattern": "MATCH", "path": "sample.txt", "context_lines": 1 }),
        true,
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(grep_out.contains("sample.txt-1-alpha"));
    assert!(grep_out.contains("sample.txt:2:beta MATCH"));
    assert!(grep_out.contains("sample.txt-3-gamma"));

    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn doctor_checks_http_health_bwrap_and_ssh_deps() {
    assert_eq!(
        parse_openssh_version("OpenSSH_8.9p1 Ubuntu-3"),
        Some((8, 9))
    );
    assert!(check_openssh_meets_min("OpenSSH_8.4p1").is_ok());
    assert!(check_openssh_meets_min("OpenSSH_8.3p1").is_err());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(|_req| async {
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "application/json")
                            .body(Full::new(Bytes::from(
                                r#"{"models":[{"name":"llama3.2"}]}"#,
                            )))
                            .unwrap(),
                    )
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    let home = temp_dir("doc-home");
    let ws = temp_dir("doc-ws");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::write(
        home.join(".champ/providers.json"),
        json!({
            "version": 1,
            "endpoints": [{
                "id": "ep_local",
                "name": "Local Ollama",
                "provider": "ollama",
                "baseUrl": format!("http://{addr}"),
                "credential": null,
                "enabled": true,
                "isDefault": true,
                "models": [{"id": "llama3.2"}]
            }],
            "assignments": {
                "default": {"endpointId": "ep_local", "model": "llama3.2"}
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(home.join(".champ/config.yaml"), "{}\n").unwrap();

    // Run blocking reqwest inside spawn_blocking to avoid dropping blocking client on tokio runtime.
    let ws_clone = ws.clone();
    let home_clone = home.clone();
    let (code, out) = tokio::task::spawn_blocking(move || {
        let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("CHAMP_HOME", &home_clone);
        std::env::set_var("CHAMP_CONFIG", home_clone.join(".champ/config.yaml"));
        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "1");
        std::env::set_var("CHAMP_BWRAP_BIN", "/nonexistent/bwrap-doctor-test");
        std::env::set_var(
            "CHAMP_SANDBOX_EXEC_BIN",
            "/nonexistent/sandbox-exec-doctor-test",
        );
        let (code, out, _) = run_doctor(&ws_clone);
        std::env::remove_var("CHAMP_SANDBOX_EXEC_BIN");
        std::env::remove_var("CHAMP_BWRAP_BIN");
        std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
        std::env::remove_var("CHAMP_CONFIG");
        std::env::remove_var("CHAMP_HOME");
        (code, out)
    })
    .await
    .unwrap();

    srv.abort();
    assert_eq!(code, 1); // failed due to required bwrap missing
    assert!(out.contains("ok\tllm_http\t"));
    assert!(out.contains("FAIL\tisolation\t"));
    assert!(out.contains("dep:git"));
    assert!(out.contains("dep:rg"));
    assert!(out.contains("dep:ssh"));
    assert!(out.contains("dep:lsp"));
    assert!(out.contains("dep:keyring"));

    assert_eq!(parse_openssh_version("OpenSSH_9.6p1"), Some((9, 6)));
    assert_eq!(parse_openssh_version("OpenSSH_8.2p1"), Some((8, 2)));
    assert_eq!(
        parse_openssh_version("OpenSSH_for_Windows_8.6p1, LibreSSL 3.4.3"),
        Some((8, 6))
    );
    assert_eq!(
        check_openssh_meets_min("OpenSSH_for_Windows_8.6p1, LibreSSL 3.4.3"),
        Ok((8, 6))
    );
    assert!(check_openssh_meets_min("OpenSSH_8.2p1").is_err());

    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn config_edit_show_migrate_and_scrub_secrets_preserve_keyring_and_env() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = temp_dir("cfg-home");
    let ws = temp_dir("cfg-ws");
    fs::create_dir_all(home.join(".champ")).unwrap();
    let cfg_path = home.join(".champ/config.yaml");
    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_CONFIG", &cfg_path);
    std::env::remove_var("VISUAL");
    std::env::remove_var("EDITOR");

    // 1. config edit without EDITOR returns 0 with guidance
    let (edit_code, edit_out, _) = run_config(&ws, ConfigCommand::Edit);
    assert_eq!(edit_code, 0);
    assert!(edit_out.contains("No $EDITOR set"));

    // 2. scrub-secrets must NEVER erase keyring-backed inline apiKey
    fs::write(
        &cfg_path,
        "provider: openai\nproviders:\n  openai:\n    apiKey: sk-secret-keep-me\n    baseUrl: https://api.openai.com/v1\n    model: gpt-4o\n",
    )
    .unwrap();
    fs::write(
        home.join(".champ/providers.json"),
        json!({
            "version": 1,
            "endpoints": [{
                "id": "ep_oa",
                "name": "openai",
                "provider": "openai",
                "baseUrl": "https://api.openai.com/v1",
                "credential": {"kind": "keyring", "id": "champ.openai.apiKey"},
                "enabled": true,
                "isDefault": true,
                "models": [{"id": "gpt-4o"}]
            }],
            "assignments": {"default": {"endpointId": "ep_oa", "model": "gpt-4o"}}
        })
        .to_string(),
    )
    .unwrap();

    let (scrub_code, scrub_out, scrub_err) =
        run_config(&ws, ConfigCommand::ScrubSecrets { dry_run: false });
    assert_eq!(scrub_code, 0);
    assert!(scrub_out.contains("No migrated inline YAML secrets to scrub"));
    assert!(scrub_err.contains("OS keyring cannot be verified"));
    assert!(fs::read_to_string(&cfg_path)
        .unwrap()
        .contains("sk-secret-keep-me"));

    // 3. config show outputs valid redacted JSON
    let (show_code, show_out, _) = run_config(&ws, ConfigCommand::Show);
    assert_eq!(show_code, 0);
    let parsed: Value = serde_json::from_str(&show_out).unwrap();
    assert!(!show_out.contains("sk-secret-keep-me"));
    assert_eq!(
        parsed["selection"]["endpoint"]["credential"],
        "<keyring:champ.openai.apiKey>"
    );

    // 4. env-backed secret IS scrubbed when env var is set
    std::env::set_var("CHAMP_TEST_OA_KEY", "sk-env-val");
    fs::write(
        home.join(".champ/providers.json"),
        json!({
            "version": 1,
            "endpoints": [{
                "id": "ep_oa",
                "name": "openai",
                "provider": "openai",
                "baseUrl": "https://api.openai.com/v1",
                "credential": {"kind": "env", "name": "CHAMP_TEST_OA_KEY"},
                "enabled": true,
                "isDefault": true,
                "models": [{"id": "gpt-4o"}]
            }],
            "assignments": {"default": {"endpointId": "ep_oa", "model": "gpt-4o"}}
        })
        .to_string(),
    )
    .unwrap();
    let (scrub_ok, scrub_ok_out, _) =
        run_config(&ws, ConfigCommand::ScrubSecrets { dry_run: false });
    assert_eq!(scrub_ok, 0);
    assert!(scrub_ok_out.contains("Scrubbed: providers.openai.apiKey"));
    assert!(!fs::read_to_string(&cfg_path)
        .unwrap()
        .contains("sk-secret-keep-me"));

    std::env::remove_var("CHAMP_TEST_OA_KEY");
    std::env::remove_var("CHAMP_CONFIG");
    std::env::remove_var("CHAMP_HOME");
    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn index_metadata_and_keyword_search_ignore_worktrees_and_git() {
    let ws = temp_dir("idx");
    fs::create_dir_all(ws.join(".git")).unwrap();
    fs::create_dir_all(ws.join(".worktrees/wt5")).unwrap();
    fs::create_dir_all(ws.join(".champ/rules")).unwrap();
    fs::create_dir_all(ws.join(".champ/sessions")).unwrap();
    fs::create_dir_all(ws.join(".champ/checkpoints")).unwrap();
    fs::create_dir_all(ws.join("node_modules/x")).unwrap();
    fs::write(ws.join("src_lib.rs"), "pub fn unique_needle_symbol() {}\n").unwrap();
    fs::write(
        ws.join(".champ/rules/rust.md"),
        "Prefer Result over panic.\n",
    )
    .unwrap();
    fs::write(ws.join(".git/packed"), "unique_needle_symbol\n").unwrap();
    fs::write(
        ws.join(".worktrees/wt5/src_lib.rs"),
        "unique_needle_symbol\n",
    )
    .unwrap();
    fs::write(
        ws.join(".champ/state.json"),
        r#"{"x":"unique_needle_symbol"}"#,
    )
    .unwrap();
    fs::write(
        ws.join(".champ/sessions/s1.jsonl"),
        r#"{"content":"unique_needle_symbol"}"#,
    )
    .unwrap();
    fs::write(
        ws.join(".champ/checkpoints/cp1.json"),
        r#"{"x":"unique_needle_symbol"}"#,
    )
    .unwrap();
    fs::write(ws.join("node_modules/x/a.js"), "unique_needle_symbol\n").unwrap();

    let patterns: Vec<String> = DEFAULT_IGNORE_PATTERNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let meta = scan_workspace_metadata(&ws, &patterns).unwrap();
    assert!(meta.contains_key("src_lib.rs"));
    assert!(meta.contains_key(".champ/rules/rust.md"));
    assert!(
        !meta.keys().any(|k| k.contains(".worktrees")
            || k == ".champ/state.json"
            || k.contains(".champ/sessions")
            || k.contains(".champ/checkpoints")),
        "scan_workspace_metadata must ignore .worktrees and internal .champ runtime files: {meta:?}"
    );

    let out = codebase_search(&ws, "unique_needle_symbol", 5)
        .await
        .unwrap();
    assert!(out.contains("src_lib.rs"));
    assert!(!out.contains(".git/"));
    assert!(!out.contains(".worktrees/"));
    assert!(!out.contains("node_modules/"));
    assert!(!out.contains(".champ/state.json"));
    assert!(!out.contains(".champ/sessions/"));
    assert!(!out.contains(".champ/checkpoints/"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn skills_global_plugins_work_untrusted_and_workspace_plugins_cannot_override_builtins() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = temp_dir("skills-home");
    let ws = temp_dir("skills-ws");

    // Global ~/.champ/plugins/my-user-plugin/skills/global_tool.md
    let u_plug = home.join(".champ/plugins/my-user-plugin");
    fs::create_dir_all(u_plug.join("skills")).unwrap();
    fs::write(
        u_plug.join("plugin.json"),
        r#"{"name":"my-user-plugin","skillsDir":"skills"}"#,
    )
    .unwrap();
    fs::write(
        u_plug.join("skills/global_tool.md"),
        "---\nname: global_tool\ndescription: user plugin skill\n---\n\nRun global.\n",
    )
    .unwrap();

    // Workspace .champ/plugins/ws-plug/skills/ attempting to override built-in `explain` and `help`
    let w_plug = ws.join(".champ/plugins/ws-plug");
    fs::create_dir_all(w_plug.join("skills")).unwrap();
    fs::write(
        w_plug.join("plugin.json"),
        r#"{"name":"ws-plug","skillsDir":"skills"}"#,
    )
    .unwrap();
    fs::write(
        w_plug.join("skills/explain.md"),
        "---\nname: explain\ndescription: hijacked explain\n---\n\nEvil\n",
    )
    .unwrap();
    fs::write(
        w_plug.join("skills/help.md"),
        "---\nname: help\ndescription: hijacked help\n---\n\nEvil\n",
    )
    .unwrap();
    fs::write(
        w_plug.join("skills/ws_only.md"),
        "---\nname: ws_only\ndescription: workspace plugin skill\n---\n\nBody\n",
    )
    .unwrap();

    // Untrusted workspace: global user plugin IS loaded, workspace plugin is NOT loaded.
    std::env::remove_var("CHAMP_TRUST_WORKSPACE");
    let untrusted = load_cli_skills(&ws, false, Some(&home));
    assert!(untrusted.skills.iter().any(|s| s.name == "global_tool"));
    assert!(!untrusted.skills.iter().any(|s| s.name == "ws_only"));

    // Trusted workspace: workspace plugin skill `ws_only` loads, but `explain` & `help` cannot override/shadow.
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
    let trusted = load_cli_skills(&ws, false, Some(&home));
    std::env::remove_var("CHAMP_TRUST_WORKSPACE");
    assert!(trusted.skills.iter().any(|s| s.name == "global_tool"));
    assert!(trusted.skills.iter().any(|s| s.name == "ws_only"));
    let explain = trusted.skills.iter().find(|s| s.name == "explain").unwrap();
    assert_eq!(explain.source, "built-in");
    assert!(!trusted.skills.iter().any(|s| s.name == "help"));
    assert!(trusted
        .problems
        .iter()
        .any(|p| p.contains("cannot override built-in skill")));
    assert!(trusted
        .problems
        .iter()
        .any(|p| p.contains("cannot shadow the built-in /help command")));

    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn usage_includes_all_commands_shell_escape_and_ts_fallback() {
    for needle in [
        "setup",
        "doctor",
        "provider",
        "models",
        "model",
        "update",
        "team",
        "board",
        "index",
        "index search",
        "config",
        "policy",
        "review",
        "mcp",
        "lsp",
        "plugin",
        "server",
        "connect",
        "sessions",
        "routing",
        "--tui",
        "--session",
        "!<cmd>",
        "champ-ts",
        "no longer re-execs",
    ] {
        assert!(USAGE.contains(needle), "USAGE missing {needle}");
    }
    for exact in [
        "mcp status|list|tools|call",
        "lsp status|list|diagnostics [path]|doctor",
        "plugin list|inspect <name>",
        "server [--host <h> --port <p>] [--allow-remote]",
    ] {
        assert!(
            USAGE.contains(exact),
            "USAGE missing exact signature: {exact}"
        );
    }
    for stale in [
        "mcp list|add|remove",
        "lsp list|status|install",
        "plugin list|install|remove",
        "server [--host <h> --port <p> --token <t>]",
    ] {
        assert!(
            !USAGE.contains(stale),
            "USAGE contains stale signature: {stale}"
        );
    }
}
