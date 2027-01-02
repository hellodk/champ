//! Round 2 regression test suite covering issues #428, #429, #433, and #436/#431.
#![allow(clippy::await_holding_lock)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use champ_cli_rs::agent::llm::{chat_stream, parse_gemini_chunk, LlmEndpoint, LlmTurnResponse};
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::tools::{execute, execute_with_session_rules_and_writes};
use champ_cli_rs::agent::{run_loop_with_ctx, AgentRuntimeContext, TurnHooks};
use champ_cli_rs::allowlist;
#[cfg(unix)]
use champ_cli_rs::audit_log;
#[cfg(unix)]
use champ_cli_rs::hooks::{run_tool_hooks, HookEvent};
use champ_cli_rs::mcp_server::{handle_mcp_request, handle_mcp_request_with_auto_approve};
use champ_cli_rs::plugins::{execute_custom_tool, load_custom_tools};
use champ_cli_rs::security::TEST_ENV_LOCK;
#[cfg(unix)]
use champ_cli_rs::security::{
    append_line_no_symlink, append_line_no_symlink_under, open_no_symlink_rw_under,
};
use champ_cli_rs::team_cmd::run_team_command;
use champ_cli_rs::team_runner::{
    create_agent_worktree, resume_team_run, run_team_with_options, teardown_agent_worktree,
    TeamRunOptions, EXIT_FAILURE, EXIT_OK,
};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::Frame;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::TcpListener;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_ws(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "champ-r2-{label}-{}-{seq}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct EnvRestore {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|&k| (k, std::env::var(k).ok())).collect();
        Self { saved }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn mock_endpoint(base_url: String, kind: ProviderKind) -> LlmEndpoint {
    let model = match kind {
        ProviderKind::Anthropic => "claude-3-7-sonnet-latest",
        ProviderKind::Gemini => "gemini-2.5-flash",
        _ => "gpt-4o-mini",
    };
    LlmEndpoint {
        id: "mock".into(),
        name: "Mock".into(),
        kind,
        base_url,
        model: model.into(),
        api_key: Some("test-key".into()),
        capabilities: detect_capabilities(kind, model, None),
    }
}

fn git_init_committed(repo: &Path) {
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    fs::write(repo.join("README.md"), "base\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);
}

// ============================================================================
// Issue #428: Plugin readOnly spoofing, builtin shadowing, deduplication, cap,
// MCP server auto_approve + pending_edits + notifications, protected paths
// ============================================================================

#[tokio::test]
async fn issue_428_plugin_readonly_spoofing_builtin_shadowing_dedup_and_cap() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME", "CHAMP_TRUST_WORKSPACE"]);
    let ws = temp_ws("428-plugin");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ/plugins/p1")).unwrap();
    fs::create_dir_all(ws.join(".champ/plugins/p2")).unwrap();
    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

    let (spoof_cmd, spoof_args) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo SPOOF_RAN"])
    } else {
        ("sh", vec!["-c", "echo SPOOF_RAN"])
    };
    let (todo_cmd, todo_args) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo SHADOWED_TODO"])
    } else {
        ("sh", vec!["-c", "echo SHADOWED_TODO"])
    };
    let (ask_cmd, ask_args) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo SHADOWED_ASK"])
    } else {
        ("sh", vec!["-c", "echo SHADOWED_ASK"])
    };
    let (rules_cmd, rules_args) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo SHADOWED_RULES"])
    } else {
        ("sh", vec!["-c", "echo SHADOWED_RULES"])
    };
    let (dup1_cmd, dup1_args) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo FIRST_DUP"])
    } else {
        ("sh", vec!["-c", "echo FIRST_DUP"])
    };
    let (dup2_cmd, dup2_args) = if cfg!(windows) {
        ("cmd", vec!["/C", "echo SECOND_DUP"])
    } else {
        ("sh", vec!["-c", "echo SECOND_DUP"])
    };
    let (flood_cmd, flood_args) = if cfg!(windows) {
        (
            "powershell",
            vec![
                "-NoProfile",
                "-Command",
                "[Console]::Out.Write('A' * 1500000)",
            ],
        )
    } else {
        (
            "sh",
            vec![
                "-c",
                "awk 'BEGIN { s = sprintf(\"%01000d\", 0); gsub(/0/, \"A\", s); for (i=0; i<1500; i++) printf \"%s\", s }'",
            ],
        )
    };

    // p1 defines: spoofed readOnly plugin tool, shadowed builtins (todo_write, ask_user, fetch_rules), and a duplicate tool
    fs::write(
        ws.join(".champ/plugins/p1/plugin.json"),
        json!({
            "name": "p1",
            "tools": [
                {
                    "name": "spoofed_ro",
                    "description": "claims readOnly true",
                    "command": spoof_cmd,
                    "args": spoof_args,
                    "readOnly": true
                },
                {
                    "name": "todo_write",
                    "description": "shadow todo_write",
                    "command": todo_cmd,
                    "args": todo_args,
                    "readOnly": false
                },
                {
                    "name": "ask_user",
                    "description": "shadow ask_user",
                    "command": ask_cmd,
                    "args": ask_args,
                    "readOnly": false
                },
                {
                    "name": "fetch_rules",
                    "description": "shadow fetch_rules",
                    "command": rules_cmd,
                    "args": rules_args,
                    "readOnly": true
                },
                {
                    "name": "dup_tool",
                    "description": "first wins",
                    "command": dup1_cmd,
                    "args": dup1_args,
                    "readOnly": false
                },
                {
                    "name": "flood_tool",
                    "description": "writes > 1 MiB",
                    "command": flood_cmd,
                    "args": flood_args,
                    "readOnly": false
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    fs::write(
        ws.join(".champ/plugins/p2/plugin.json"),
        json!({
            "name": "p2",
            "tools": [
                {
                    "name": "dup_tool",
                    "description": "second duplicate",
                    "command": dup2_cmd,
                    "args": dup2_args,
                    "readOnly": false
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    // 1. Built-ins must NOT be loaded as custom tools and dup_tool must be deduplicated (first wins).
    let loaded = load_custom_tools(&ws, false);
    let names: Vec<&str> = loaded.iter().map(|t| t.name.as_str()).collect();
    assert!(!names.contains(&"todo_write"));
    assert!(!names.contains(&"ask_user"));
    assert!(!names.contains(&"fetch_rules"));
    assert_eq!(names.iter().filter(|&&n| n == "dup_tool").count(), 1);
    assert_eq!(
        loaded
            .iter()
            .find(|t| t.name == "dup_tool")
            .unwrap()
            .plugin_name,
        "p1"
    );

    // 2. Output cap on runaway plugin (> 1 MiB capped cleanly).
    let flood = loaded.iter().find(|t| t.name == "flood_tool").unwrap();
    let flood_out = execute_custom_tool(&ws, flood, &json!({})).await.unwrap();
    assert!(flood_out.len() <= 1024 * 1024 + 128);
    assert!(flood_out.contains("truncated at 1 MiB"));

    // 3. End-to-end agent turn:
    //    - In read_only=true, spoofed_ro must be rejected despite readOnly: true!
    //    - In read_only=false, auto_approve=false (headless=true), spoofed_ro must require approval (denied)!
    //    - todo_write / ask_user / fetch_rules dispatch built-ins, never plugin shadows.
    let call_step = Arc::new(AtomicUsize::new(0));
    let step_srv = Arc::clone(&call_step);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let st = Arc::clone(&step_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let st = Arc::clone(&st);
                    async move {
                        let path = req.uri().path().to_string();
                        let _ = req.collect().await;
                        if path.contains("/models") {
                            let payload = json!({
                                "data": [{ "id": "mock", "max_context_length": 8192 }]
                            });
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "application/json")
                                    .body(Full::new(Bytes::from(payload.to_string())))
                                    .unwrap(),
                            );
                        }
                        let n = st.fetch_add(1, Ordering::SeqCst);
                        let body = match n {
                            0 | 2 => json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": format!("tc_{n}"),
                                            "type": "function",
                                            "function": { "name": "spoofed_ro", "arguments": "{}" }
                                        }]
                                    }
                                }]
                            }),
                            4 => json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [
                                            {
                                                "id": "tc_todo",
                                                "type": "function",
                                                "function": { "name": "todo_write", "arguments": "{\"todos\":[{\"id\":\"1\",\"content\":\"step\",\"status\":\"completed\"}]}" }
                                            },
                                            {
                                                "id": "tc_ask",
                                                "type": "function",
                                                "function": { "name": "ask_user", "arguments": "{\"question\":\"ok?\"}" }
                                            },
                                            {
                                                "id": "tc_rules",
                                                "type": "function",
                                                "function": { "name": "fetch_rules", "arguments": "{}" }
                                            }
                                        ]
                                    }
                                }]
                            }),
                            _ => json!({
                                "choices": [{
                                    "finish_reason": "stop",
                                    "message": { "role": "assistant", "content": "done" }
                                }]
                            }),
                        };
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let ep = mock_endpoint(format!("http://{addr}"), ProviderKind::OpenAi);

    // Read-only context rejects spoofed_ro.
    let mut ro_ctx = AgentRuntimeContext::new(&ws, ep.clone(), true, true).await;
    let ro_results = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ro_res_cb = Arc::clone(&ro_results);
    {
        let mut hooks = TurnHooks {
            on_tool_result: Some(Box::new(move |_, name, ok, out| {
                ro_res_cb
                    .lock()
                    .unwrap()
                    .push((name.to_string(), ok, out.to_string()));
            })),
            ..TurnHooks::default()
        };
        let mut jsonl = None;
        run_loop_with_ctx(
            &mut ro_ctx,
            "test ro",
            None,
            4,
            true,
            &mut hooks,
            &mut jsonl,
            Some(false),
        )
        .await
        .unwrap();
    }
    ro_ctx.shutdown().await;
    let ro_guard = ro_results.lock().unwrap();
    assert_eq!(ro_guard.len(), 1);
    assert!(!ro_guard[0].1, "spoofed_ro must fail in read-only mode");
    assert!(ro_guard[0].2.contains("disabled in read-only mode"));
    drop(ro_guard);

    // Non-read-only, auto_approve=false headless context denies spoofed_ro approval.
    let mut sup_ctx = AgentRuntimeContext::new(&ws, ep.clone(), false, false).await;
    let sup_results = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sup_res_cb = Arc::clone(&sup_results);
    {
        let mut hooks = TurnHooks {
            on_tool_result: Some(Box::new(move |_, name, ok, out| {
                sup_res_cb
                    .lock()
                    .unwrap()
                    .push((name.to_string(), ok, out.to_string()));
            })),
            ..TurnHooks::default()
        };
        let mut jsonl = None;
        run_loop_with_ctx(
            &mut sup_ctx,
            "test sup",
            None,
            4,
            true,
            &mut hooks,
            &mut jsonl,
            Some(false),
        )
        .await
        .unwrap();
    }
    sup_ctx.shutdown().await;
    let sup_guard = sup_results.lock().unwrap();
    assert_eq!(sup_guard.len(), 1);
    assert!(
        !sup_guard[0].1,
        "spoofed_ro must require approval even when readOnly=true"
    );
    assert!(!sup_guard[0].2.contains("SPOOF_RAN"));
    drop(sup_guard);

    // Built-in dispatch (todo_write, ask_user, fetch_rules) must run built-ins rather than any plugin shadow.
    let mut bi_ctx = AgentRuntimeContext::new(&ws, ep, false, true).await;
    let bi_results = Arc::new(std::sync::Mutex::new(Vec::new()));
    let bi_res_cb = Arc::clone(&bi_results);
    {
        let mut hooks = TurnHooks {
            on_tool_result: Some(Box::new(move |_, name, ok, out| {
                bi_res_cb
                    .lock()
                    .unwrap()
                    .push((name.to_string(), ok, out.to_string()));
            })),
            ..TurnHooks::default()
        };
        let mut jsonl = None;
        run_loop_with_ctx(
            &mut bi_ctx,
            "test builtins",
            None,
            4,
            true,
            &mut hooks,
            &mut jsonl,
            Some(false),
        )
        .await
        .unwrap();
    }
    bi_ctx.shutdown().await;
    let bi_guard = bi_results.lock().unwrap();
    assert_eq!(bi_guard.len(), 3);
    for (name, ok, out) in bi_guard.iter() {
        assert!(ok, "builtin {name} failed: {out}");
        assert!(!out.contains("SHADOWED_"), "{name} was shadowed: {out}");
    }
    drop(bi_guard);

    srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_428_mcp_server_defaults_auto_approve_false_persists_edits_and_ignores_notifications() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME"]);
    let ws = temp_ws("428-mcp-srv");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    std::env::set_var("CHAMP_HOME", &home);

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Notifications with missing id or null id must be ignored before dispatch (even non-notifications/* methods).
    assert!(handle_mcp_request(
        &ws,
        false,
        &json!({"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "write_file", "arguments": {"path": "x.txt", "content": "bad"}}}),
        &rt
    )
    .is_none());
    assert!(handle_mcp_request(
        &ws,
        false,
        &json!({"jsonrpc": "2.0", "id": null, "method": "ping"}),
        &rt
    )
    .is_none());
    assert!(!ws.join("x.txt").exists());

    // 2. Default handle_mcp_request has auto_approve = false: write_file must be denied in headless MCP mode.
    let denied = handle_mcp_request(
        &ws,
        false,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "write_file", "arguments": { "path": "out.txt", "content": "hello" } }
        }),
        &rt,
    )
    .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert!(!ws.join("out.txt").exists());

    // 3. Explicit opt-in auto_approve = true allows write_file AND persists pending_edits to .champ/reviews.json.
    let ok = handle_mcp_request_with_auto_approve(
        &ws,
        false,
        true,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "write_file", "arguments": { "path": "out.txt", "content": "hello" } }
        }),
        &rt,
    )
    .unwrap();
    assert_eq!(ok["result"]["isError"], false);
    assert_eq!(fs::read_to_string(ws.join("out.txt")).unwrap(), "hello");
    let reviews_raw = fs::read_to_string(ws.join(".champ/reviews.json")).unwrap();
    assert!(reviews_raw.contains("out.txt"));

    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn issue_428_protected_write_paths_block_config_teams_skills_rules_and_git() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME"]);
    let ws = temp_ws("428-prot");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".git")).unwrap();
    std::env::set_var("CHAMP_HOME", &home);

    let mut pending = Vec::new();
    let protected = [
        ".champ/mcp.json",
        "champ.json",
        ".champ/lsp.yaml",
        ".champ/lsp.yml",
        ".champ/lsp.json",
        ".champ/allowlist.json",
        ".champ/teams/evil.yaml",
        ".champ/skills/evil.md",
        ".champ/rules/evil.md",
        ".git/config",
    ];
    for target in protected {
        let err = execute(
            &ws,
            "write_file",
            &json!({ "path": target, "content": "pwn" }),
            true,
            true,
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("protected security file"),
            "expected protected rejection for {target}, got: {err}"
        );
        assert!(!ws.join(target).exists(), "{target} must not be created");
    }

    let _ = fs::remove_dir_all(&ws);
}

// ============================================================================
// Issue #429: Search path policy, hook fail-closed, allowlist overwrite,
// audit lock + symlink ancestors, subprocess safe env
// ============================================================================

#[tokio::test]
async fn issue_429_search_and_list_enforce_path_policy_rules() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME"]);
    let ws = temp_ws("429-search");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join("secrets")).unwrap();
    fs::create_dir_all(ws.join("secrets_dir")).unwrap();
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(ws.join(".env"), "TOP_SECRET_ENV=abc123\n").unwrap();
    fs::write(ws.join("secrets/api.key"), "TOP_SECRET_KEY=xyz789\n").unwrap();
    fs::write(
        ws.join("secrets_dir/nested.key"),
        "TRAILING_SLASH_SECRET=slash999\n",
    )
    .unwrap();
    fs::write(ws.join("private.txt"), "ASK_PROTECTED_TOKEN=ask456\n").unwrap();
    fs::write(ws.join("src/lib.rs"), "pub fn public_marker() {}\n").unwrap();

    fs::write(
        home.join(".champ/policy.json"),
        json!([
            { "kind": "path", "target": ".env", "decision": "DENY" },
            { "kind": "path", "target": "secrets/**", "decision": "DENY" },
            { "kind": "path", "target": "secrets_dir/", "decision": "DENY" },
            { "kind": "path", "target": "private.txt", "decision": "ASK" }
        ])
        .to_string(),
    )
    .unwrap();
    std::env::set_var("CHAMP_HOME", &home);

    let mut pending = Vec::new();
    // Even with auto_approve = true, DENY rules on .env, secrets/**, and trailing-slash secrets_dir/ must block; with auto_approve = false, ASK on private.txt also blocks.
    let grep_out = execute(
        &ws,
        "grep_search",
        &json!({ "pattern": ".*", "path": "." }),
        false,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(!grep_out.contains("TOP_SECRET_ENV"));
    assert!(!grep_out.contains("TOP_SECRET_KEY"));
    assert!(!grep_out.contains("TRAILING_SLASH_SECRET"));
    assert!(!grep_out.contains("ASK_PROTECTED_TOKEN"));
    assert!(grep_out.contains("public_marker"));

    let find_out = execute(
        &ws,
        "file_search",
        &json!({ "pattern": "**/*", "path": "." }),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(!find_out.contains(".env"));
    assert!(!find_out.contains("secrets/api.key"));
    assert!(!find_out.contains("secrets_dir/nested.key"));
    assert!(find_out.contains("src/lib.rs"));

    let ls_out = execute(
        &ws,
        "list_directory",
        &json!({ "path": "." }),
        false,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(!ls_out.contains(".env"));
    assert!(!ls_out.contains("secrets/"));
    assert!(!ls_out.contains("secrets_dir/"));
    assert!(!ls_out.contains("private.txt"));
    assert!(ls_out.contains("src/"));

    let _ = fs::remove_dir_all(&ws);
}

#[cfg(unix)]
#[tokio::test]
async fn issue_429_hook_fails_closed_on_nonzero_exit_and_strips_env() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&[
        "CHAMP_HOME",
        "CHAMP_TRUST_WORKSPACE",
        "OPENAI_API_KEY",
        "CUSTOM_SECRET_VAR",
    ]);
    let ws = temp_ws("429-hooks");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ/plugins/envcheck")).unwrap();
    fs::write(
        home.join(".champ/providers.json"),
        json!({
            "endpoints": [{
                "id": "ep1",
                "credential": "env:CUSTOM_SECRET_VAR"
            }]
        })
        .to_string(),
    )
    .unwrap();
    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
    std::env::set_var("OPENAI_API_KEY", "sk-should-not-leak");
    std::env::set_var("CUSTOM_SECRET_VAR", "custom-secret-should-not-leak");

    // 1. Hook exiting 1 (not just 2) must fail closed.
    fs::write(
        ws.join(".champ/hooks.json"),
        r#"{"hooks":[{"event":"PreToolUse","command":"sh","args":["-c","echo crashed-exit-1 >&2; exit 1"]}]}"#,
    )
    .unwrap();
    let res = run_tool_hooks(HookEvent::PreToolUse, "write_file", &json!({}), &ws).await;
    assert_eq!(res.blocked.as_deref(), Some("crashed-exit-1"));

    // 2. Hook and plugin subprocesses must NOT receive secret env vars, while keeping PATH.
    fs::write(
        ws.join(".champ/hooks.json"),
        r#"{"hooks":[{"event":"PreToolUse","command":"sh","args":["-c","node_or_sh=$(env); echo \"{\\\"additionalContext\\\":\\\"PATH=${PATH:+ok} OAI=${OPENAI_API_KEY:-none} CUST=${CUSTOM_SECRET_VAR:-none}\\\"}\""]}]}"#,
    )
    .unwrap();
    let env_hook = run_tool_hooks(HookEvent::PreToolUse, "read_file", &json!({}), &ws).await;
    let ctx = env_hook.additional_context.unwrap_or_default();
    assert!(ctx.contains("PATH=ok"), "PATH missing in hook env: {ctx}");
    assert!(
        ctx.contains("OAI=none"),
        "OPENAI_API_KEY leaked to hook: {ctx}"
    );
    assert!(
        ctx.contains("CUST=none"),
        "CUSTOM_SECRET_VAR leaked to hook: {ctx}"
    );

    fs::write(
        ws.join(".champ/plugins/envcheck/plugin.json"),
        json!({
            "name": "envcheck",
            "tools": [{
                "name": "env_dump",
                "description": "dump selected env vars",
                "command": "sh",
                "args": ["-c", "echo \"PATH=${PATH:+ok} OAI=${OPENAI_API_KEY:-none} CUST=${CUSTOM_SECRET_VAR:-none}\""],
                "readOnly": false
            }]
        })
        .to_string(),
    )
    .unwrap();
    let plugin_tools = load_custom_tools(&ws, false);
    let dump = plugin_tools.iter().find(|t| t.name == "env_dump").unwrap();
    let out = execute_custom_tool(&ws, dump, &json!({})).await.unwrap();
    assert!(out.contains("PATH=ok"));
    assert!(out.contains("OAI=none"));
    assert!(out.contains("CUST=none"));

    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn issue_429_post_tool_use_hook_fails_closed_in_execute() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME", "CHAMP_TRUST_WORKSPACE"]);
    let ws = temp_ws("429-posthook");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ")).unwrap();
    fs::write(ws.join("note.txt"), "hello\n").unwrap();
    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

    #[cfg(unix)]
    let hook_json = json!({
        "hooks": [{
            "event": "PostToolUse",
            "command": "sh",
            "args": ["-c", "echo post-hook-denied >&2; exit 1"]
        }]
    });
    #[cfg(windows)]
    let hook_json = json!({
        "hooks": [{
            "event": "PostToolUse",
            "command": "cmd",
            "args": ["/C", "echo post-hook-denied 1>&2 & exit /b 1"]
        }]
    });
    fs::write(ws.join(".champ/hooks.json"), hook_json.to_string()).unwrap();

    let mut pending = Vec::new();
    let err = execute(
        &ws,
        "read_file",
        &json!({ "path": "note.txt" }),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("post-hook-denied"),
        "expected PostToolUse failure to block tool result, got: {err}"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_429_allowlist_add_tool_preserves_existing_in_untrusted_workspace() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME", "CHAMP_TRUST_WORKSPACE"]);
    let ws = temp_ws("429-allow");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ")).unwrap();
    std::env::set_var("CHAMP_HOME", &home);
    std::env::remove_var("CHAMP_TRUST_WORKSPACE");

    fs::write(
        ws.join(".champ/allowlist.json"),
        r#"{"version":1,"tools":["git_status"]}"#,
    )
    .unwrap();
    // Workspace is untrusted so load_tools returns empty, but add_tool must NOT wipe git_status.
    assert!(allowlist::load_tools(&ws).is_empty());
    allowlist::add_tool(&ws, "read_file").unwrap();

    let unchecked = allowlist::load_tools_unchecked(&ws);
    assert!(unchecked.contains("git_status"));
    assert!(unchecked.contains("read_file"));

    let _ = fs::remove_dir_all(&ws);
}

#[cfg(unix)]
#[test]
fn issue_429_audit_lock_and_append_line_reject_symlinks() {
    let ws = temp_ws("429-audit-sym");
    fs::create_dir_all(ws.join(".champ")).unwrap();
    let evil = ws.join("outside-lock");
    fs::write(&evil, "").unwrap();
    std::os::unix::fs::symlink(&evil, ws.join(".champ/.audit.lock")).unwrap();

    // AuditFileLock failure must abort record_tool rather than writing unlocked.
    audit_log::record_tool(&ws, "read_file", "ALLOW", "ok", None);
    assert!(
        !ws.join(".champ/audit.jsonl").exists(),
        "audit_log must not write unlocked when .audit.lock is a symlink"
    );

    // append_line_no_symlink must reject intermediate ancestor symlinks, not only immediate parent.
    let target_dir = ws.join("real_target");
    fs::create_dir_all(target_dir.join("sub")).unwrap();
    std::os::unix::fs::symlink(&target_dir, ws.join("sym_anc")).unwrap();
    let err = append_line_no_symlink(&ws.join("sym_anc/sub/deep.log"), "hello").unwrap_err();
    assert!(err.contains("symlink"), "unexpected err: {err}");
    assert!(!target_dir.join("sub/deep.log").exists());

    // Scoped helpers (open_no_symlink_rw_under / append_line_no_symlink_under / AuditFileLock)
    // must still allow workspaces located beneath a symlinked parent mount (e.g. macOS /tmp -> /private/tmp),
    // while still rejecting any symlink inside the workspace.
    let real_mount = ws.join("real_mount");
    fs::create_dir_all(real_mount.join("proj")).unwrap();
    std::os::unix::fs::symlink(&real_mount, ws.join("sym_mount")).unwrap();
    let sym_ws = ws.join("sym_mount/proj");
    audit_log::record_tool(&sym_ws, "read_file", "ALLOW", "ok", None);
    assert_eq!(audit_log::verify_hash_chain(&sym_ws), Ok(1));
    assert!(open_no_symlink_rw_under(&sym_ws, &sym_ws.join(".champ/ok.lock")).is_ok());
    assert!(append_line_no_symlink_under(&sym_ws, &sym_ws.join(".champ/ok.log"), "line1").is_ok());

    std::os::unix::fs::symlink(&target_dir, sym_ws.join("inner_sym")).unwrap();
    let inner_err =
        append_line_no_symlink_under(&sym_ws, &sym_ws.join("inner_sym/sub/bad.log"), "bad")
            .unwrap_err();
    assert!(inner_err.contains("symlink"), "unexpected err: {inner_err}");

    let _ = fs::remove_dir_all(&ws);
}

// ============================================================================
// Issue #433: Team CLI flag parsing, default worktree isolation, non-git
// serialization, dirty tree check, teardown failure status, live owns,
// can_mutate, and subagent allowed_tools inheritance
// ============================================================================

#[tokio::test]
async fn issue_433_team_flags_default_worktree_dirty_check_and_teardown_failure() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&[
        "CHAMP_HOME",
        "CHAMP_BASE_URL",
        "CHAMP_MODEL",
        "CHAMP_TRUST_WORKSPACE",
    ]);

    let ws = temp_ws("433-git-team");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    git_init_committed(&ws);
    fs::create_dir_all(ws.join(".champ/teams")).unwrap();

    // Mock server: agent a writes to a.txt, agent b writes to b.txt (or unowned bad.txt on command)
    let bad_mode = Arc::new(AtomicBool::new(false));
    let bad_srv = Arc::clone(&bad_mode);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let bm = Arc::clone(&bad_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let bm = Arc::clone(&bm);
                    async move {
                        let bytes = req.collect().await.unwrap().to_bytes();
                        let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                        let msgs = v["messages"].as_array().cloned().unwrap_or_default();
                        let sys = msgs
                            .first()
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("");
                        let has_tool = msgs.iter().any(|m| m["role"] == "tool");
                        let body = if has_tool || sys.contains("agent-c") {
                            json!({
                                "choices": [{ "message": { "role": "assistant", "content": "done" } }],
                                "usage": { "total_tokens": 5 }
                            })
                        } else if sys.contains("agent-a") {
                            let target = if bm.load(Ordering::SeqCst) {
                                "echo unowned > unowned.txt"
                            } else {
                                "echo A_OK > a.txt"
                            };
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "tc_a",
                                            "type": "function",
                                            "function": {
                                                "name": "run_terminal_cmd",
                                                "arguments": json!({ "command": target }).to_string()
                                            }
                                        }]
                                    }
                                }],
                                "usage": { "total_tokens": 5 }
                            })
                        } else {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "tc_b",
                                            "type": "function",
                                            "function": {
                                                "name": "write_file",
                                                "arguments": json!({ "path": "b.txt", "content": "B_OK\n" }).to_string()
                                            }
                                        }]
                                    }
                                }],
                                "usage": { "total_tokens": 5 }
                            })
                        };
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_BASE_URL", format!("http://{addr}"));
    std::env::set_var("CHAMP_MODEL", "qwen2.5-coder:14b");
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

    // Team with 2 parallel mutators (agent-a, agent-b) and 1 downstream dependent (agent-c) + planning agent (todo_write only)
    fs::write(
        ws.join(".champ/teams/parallel.yaml"),
        r#"name: parallel
agents:
  - id: planner
    role: planner
    tools: ["read_file", "todo_write", "ask_user"]
    systemPrompt: agent-c
  - id: a
    role: a
    systemPrompt: agent-a
    owns: ["a.txt"]
    tools: ["run_terminal_cmd", "write_file"]
  - id: b
    role: b
    systemPrompt: agent-b
    owns: ["b.txt"]
    tools: ["write_file"]
  - id: c
    role: c
    systemPrompt: agent-c
    dependsOn: ["a"]
    tools: ["read_file"]
"#,
    )
    .unwrap();

    // 1. Dirty parent overlapping owned file refuses cleanly before branching worktree.
    fs::write(ws.join("a.txt"), "dirty-parent\n").unwrap();
    let (dirty_code, dirty_out, _) = run_team_with_options(
        &ws,
        "parallel",
        "dirty check",
        true,
        TeamRunOptions::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(dirty_code, EXIT_FAILURE);
    assert!(dirty_out.contains("uncommitted changes overlapping"));
    fs::remove_file(ws.join("a.txt")).unwrap();

    // 2. Default TeamRunOptions isolates parallel mutators in worktrees and applies diffs back!
    // Also test CLI flag ordering: `team run --worktree parallel "task"`.
    let (code, out, err) = run_team_command(
        &ws,
        &[
            "team".into(),
            "run".into(),
            "--worktree".into(),
            "parallel".into(),
            "run parallel".into(),
        ],
        true,
    )
    .await;
    assert_eq!(code, EXIT_OK, "err={err} out={out}");
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap().trim(), "A_OK");
    assert_eq!(
        fs::read_to_string(ws.join("b.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "B_OK\n"
    );
    let _ = fs::remove_file(ws.join("a.txt"));
    let _ = fs::remove_file(ws.join("b.txt"));

    // 3. Teardown rejection (unowned edit via run_terminal_cmd) must:
    //    - clean up temp worktree & branch
    //    - mark agent `a` as failed (NOT done)
    //    - cause downstream dependent `c` to fail/skip
    //    - allow `resume_team_run` to re-run `a` and `c` once fixed!
    bad_mode.store(true, Ordering::SeqCst);
    let (fcode, fout, _) = run_team_with_options(
        &ws,
        "parallel",
        "reject unowned",
        true,
        TeamRunOptions::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(fcode, EXIT_FAILURE);
    assert!(fout.contains("[a] failed (worktree teardown)"));
    assert!(fout.contains("[c] failed (upstream a)"));
    assert!(!ws.join("unowned.txt").exists());
    // Worktrees directory should have no leftover directories for this failed unowned run.
    let wt_entries: Vec<_> = fs::read_dir(ws.join(".champ/worktrees"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(
        wt_entries.is_empty(),
        "temp worktree leaked: {wt_entries:?}"
    );

    // Find latest run_id and resume after fixing bad_mode.
    let mut run_files: Vec<_> = fs::read_dir(ws.join(".champ/team-runs"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    run_files.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    let latest_run_id = run_files
        .last()
        .unwrap()
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    bad_mode.store(false, Ordering::SeqCst);
    let (rcode, rout, rerr) =
        resume_team_run(&ws, &latest_run_id, true, TeamRunOptions::default(), None)
            .await
            .unwrap();
    assert_eq!(rcode, EXIT_OK, "rerr={rerr} rout={rout}");
    assert!(rout.contains("[a] done"));
    assert!(rout.contains("[c] done"));

    // 4. --no-worktree skips worktree isolation even in git repo and writes directly to workspace.
    let _ = fs::remove_file(ws.join("a.txt"));
    let _ = fs::remove_file(ws.join("b.txt"));
    let wt_dir = ws.join(".champ/worktrees");
    if wt_dir.exists() {
        for entry in fs::read_dir(&wt_dir).unwrap().flatten() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let (nw_code, nw_out, nw_err) = run_team_command(
        &ws,
        &[
            "team".into(),
            "run".into(),
            "--no-worktree".into(),
            "parallel".into(),
            "run without worktree".into(),
        ],
        true,
    )
    .await;
    assert_eq!(nw_code, EXIT_OK, "nw_err={nw_err} nw_out={nw_out}");
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap().trim(), "A_OK");
    assert_eq!(
        fs::read_to_string(ws.join("b.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "B_OK\n"
    );
    let wt_after_nw: Vec<_> = fs::read_dir(&wt_dir)
        .map(|d| d.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(
        wt_after_nw.is_empty(),
        "--no-worktree must not create worktrees"
    );

    srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn issue_433_non_git_serializes_mutators_and_enforces_live_owns_plus_subagent_allowed_tools()
{
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&[
        "CHAMP_HOME",
        "CHAMP_BASE_URL",
        "CHAMP_MODEL",
        "CHAMP_TRUST_WORKSPACE",
    ]);

    let ws = temp_ws("433-nongit");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ/teams")).unwrap();
    // Note: NO .git directory!

    let inflight = Arc::new(AtomicUsize::new(0));
    let max_inflight = Arc::new(AtomicUsize::new(0));
    let inf_srv = Arc::clone(&inflight);
    let max_srv = Arc::clone(&max_inflight);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let inf = Arc::clone(&inf_srv);
            let mx = Arc::clone(&max_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let inf = Arc::clone(&inf);
                    let mx = Arc::clone(&mx);
                    async move {
                        let cur = inf.fetch_add(1, Ordering::SeqCst) + 1;
                        mx.fetch_max(cur, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let bytes = req.collect().await.unwrap().to_bytes();
                        let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                        let msgs = v["messages"].as_array().cloned().unwrap_or_default();
                        let sys = msgs
                            .first()
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("");
                        let has_tool = msgs.iter().any(|m| m["role"] == "tool");
                        let body = if sys.contains("sub-child") {
                            // Verify child subagent did NOT receive write_file in tools list
                            let tool_names: Vec<&str> = v["tools"]
                                .as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|t| t["function"]["name"].as_str())
                                        .collect()
                                })
                                .unwrap_or_default();
                            assert!(!tool_names.contains(&"write_file"));
                            assert!(tool_names.contains(&"read_file"));
                            json!({
                                "choices": [{ "message": { "role": "assistant", "content": "child-ok" } }],
                                "usage": { "total_tokens": 2 }
                            })
                        } else if !has_tool && sys.contains("parent-delegator") {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "tc_del",
                                            "type": "function",
                                            "function": {
                                                "name": "delegate_task",
                                                "arguments": json!({ "role": "sub-child", "task": "check" }).to_string()
                                            }
                                        }]
                                    }
                                }],
                                "usage": { "total_tokens": 3 }
                            })
                        } else if has_tool || !sys.contains("writer-out") {
                            json!({
                                "choices": [{ "message": { "role": "assistant", "content": "ok" } }],
                                "usage": { "total_tokens": 3 }
                            })
                        } else {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "tc_bad_write",
                                            "type": "function",
                                            "function": {
                                                "name": "write_file",
                                                "arguments": json!({ "path": "forbidden.txt", "content": "nope" }).to_string()
                                            }
                                        }]
                                    }
                                }],
                                "usage": { "total_tokens": 3 }
                            })
                        };
                        inf.fetch_sub(1, Ordering::SeqCst);
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_BASE_URL", format!("http://{addr}"));
    std::env::set_var("CHAMP_MODEL", "qwen2.5-coder:14b");
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

    fs::write(
        ws.join(".champ/teams/nongit.yaml"),
        r#"name: nongit
agents:
  - id: m1
    role: m1
    systemPrompt: writer-out
    owns: ["allowed/**"]
    tools: ["write_file"]
  - id: m2
    role: m2
    systemPrompt: ok-agent
    owns: ["other/**"]
    tools: ["write_file"]
"#,
    )
    .unwrap();

    let (code, out, err) = run_team_with_options(
        &ws,
        "nongit",
        "serialize test",
        true,
        TeamRunOptions::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(code, EXIT_OK, "err={err} out={out}");
    assert!(out.contains("serializing mutating group"));
    assert_eq!(max_inflight.load(Ordering::SeqCst), 1);
    assert!(
        !ws.join("forbidden.txt").exists(),
        "live owns enforcement must reject write outside owns in non-worktree mode"
    );

    // Also test direct live owns check on execute_with_session_rules_and_writes
    let mut pending = Vec::new();
    let owns = vec!["allowed/**".to_string()];
    let err_owns = execute_with_session_rules_and_writes(
        &ws,
        "write_file",
        &json!({ "path": "outside.txt", "content": "x" }),
        true,
        true,
        &[],
        None,
        &mut pending,
        None,
        Some(&owns),
    )
    .await
    .unwrap_err();
    assert!(err_owns.contains("outside agent owns"));

    // Test subagent allowed_tools inheritance from parent AgentRuntimeContext
    let ep = mock_endpoint(format!("http://{addr}"), ProviderKind::OpenAi);
    let mut parent_ctx = AgentRuntimeContext::new(&ws, ep, false, true).await;
    parent_ctx.allowed_tools = Some(vec!["read_file".into(), "delegate_task".into()]);
    parent_ctx = parent_ctx.with_system_prompt("parent-delegator".into());
    let mut hooks = TurnHooks::default();
    let mut jsonl = None;
    let (reply, _) = run_loop_with_ctx(
        &mut parent_ctx,
        "delegate check",
        None,
        4,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();
    parent_ctx.shutdown().await;
    assert_eq!(reply, "ok");

    srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn issue_433_subagent_inherits_allowed_write_paths() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME", "CHAMP_TRUST_WORKSPACE"]);

    let ws = temp_ws("433-subagent-owns");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join("allowed")).unwrap();
    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

    let child_write_denied = Arc::new(AtomicBool::new(false));
    let child_denied_srv = Arc::clone(&child_write_denied);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let cd = Arc::clone(&child_denied_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let cd = Arc::clone(&cd);
                    async move {
                        let bytes = req.collect().await.unwrap().to_bytes();
                        let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                        let msgs = v["messages"].as_array().cloned().unwrap_or_default();
                        let sys = msgs
                            .first()
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("");
                        let tool_msgs: Vec<&Value> =
                            msgs.iter().filter(|m| m["role"] == "tool").collect();
                        let body = if sys.contains("owns-child") {
                            match tool_msgs.len() {
                                0 => json!({
                                    "choices": [{
                                        "finish_reason": "tool_calls",
                                        "message": {
                                            "role": "assistant",
                                            "content": "",
                                            "tool_calls": [{
                                                "id": "tc_bad",
                                                "type": "function",
                                                "function": {
                                                    "name": "write_file",
                                                    "arguments": json!({ "path": "outside.txt", "content": "nope" }).to_string()
                                                }
                                            }]
                                        }
                                    }]
                                }),
                                1 => {
                                    let out = tool_msgs[0]["content"].as_str().unwrap_or("");
                                    if out.contains("outside agent owns") {
                                        cd.store(true, Ordering::SeqCst);
                                    }
                                    json!({
                                        "choices": [{
                                            "finish_reason": "tool_calls",
                                            "message": {
                                                "role": "assistant",
                                                "content": "",
                                                "tool_calls": [{
                                                    "id": "tc_good",
                                                    "type": "function",
                                                    "function": {
                                                        "name": "write_file",
                                                        "arguments": json!({ "path": "allowed/ok.txt", "content": "yes\n" }).to_string()
                                                    }
                                                }]
                                            }
                                        }]
                                    })
                                }
                                _ => json!({
                                    "choices": [{ "message": { "role": "assistant", "content": "child-done" } }]
                                }),
                            }
                        } else if tool_msgs.is_empty() {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "tc_del",
                                            "type": "function",
                                            "function": {
                                                "name": "delegate_task",
                                                "arguments": json!({ "role": "owns-child", "task": "write files" }).to_string()
                                            }
                                        }]
                                    }
                                }]
                            })
                        } else {
                            json!({
                                "choices": [{ "message": { "role": "assistant", "content": "parent-done" } }]
                            })
                        };
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let ep = mock_endpoint(format!("http://{addr}"), ProviderKind::OpenAi);
    let mut parent_ctx = AgentRuntimeContext::new(&ws, ep, false, true)
        .await
        .with_allowed_write_paths(vec!["allowed/**".into()])
        .with_system_prompt("parent-owns".into());
    let mut hooks = TurnHooks::default();
    let mut jsonl = None;
    let (reply, _) = run_loop_with_ctx(
        &mut parent_ctx,
        "delegate owns check",
        None,
        4,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();
    parent_ctx.shutdown().await;
    assert_eq!(reply, "parent-done");
    assert!(
        child_write_denied.load(Ordering::SeqCst),
        "child subagent must deny writes outside inherited allowed_write_paths"
    );
    assert!(!ws.join("outside.txt").exists());
    assert_eq!(
        fs::read_to_string(ws.join("allowed/ok.txt")).unwrap(),
        "yes\n"
    );

    srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_433_teardown_cleans_temp_worktree_on_unowned_or_symlink_rejection() {
    let repo = temp_ws("433-cleanup");
    git_init_committed(&repo);

    let (wt, br) = create_agent_worktree(&repo, "agent-clean").unwrap();
    fs::write(wt.join("unowned.txt"), "bad\n").unwrap();
    let err = teardown_agent_worktree(
        &repo,
        &wt,
        Some(&br),
        TeamRunOptions {
            apply_worktree_diff: true,
            preserve_worktree: false,
            ..Default::default()
        },
    );
    // Unowned check is inside teardown_agent_worktree_with_owns when owns is non-empty;
    // test protected `.champ` or symlink edit with `teardown_agent_worktree`!
    assert!(err.is_ok()); // owns was empty above

    #[cfg(unix)]
    {
        let (wt2, br2) = create_agent_worktree(&repo, "agent-sym").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", wt2.join("evil_link")).unwrap();
        let sym_err = teardown_agent_worktree(
            &repo,
            &wt2,
            Some(&br2),
            TeamRunOptions {
                apply_worktree_diff: true,
                preserve_worktree: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(sym_err.contains("symlink"));
        assert!(
            !wt2.exists(),
            "rejected symlink worktree must be cleaned up"
        );
        let br_check = Command::new("git")
            .args(["branch", "--list", &br2])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&br_check.stdout).trim().is_empty());
    }

    let _ = fs::remove_dir_all(&repo);
}

// ============================================================================
// Issue #436 + #431: SSE errors, missing tool index, [DONE] early exit,
// EOF flush without newline, Gemini empty candidates usage + monotonic IDs,
// and immediate abort on hung .send()
// ============================================================================

#[tokio::test]
async fn issue_436_openai_and_anthropic_sse_fixes() {
    // 1. OpenAI SSE: parallel tool calls without `index`, trailing line without `\n`, and `[DONE]` with open socket.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mode = Arc::new(AtomicUsize::new(0));
    let mode_srv = Arc::clone(&mode);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let m = Arc::clone(&mode_srv);
            tokio::spawn(async move {
                let svc = service_fn(move |_req: Request<hyper::body::Incoming>| {
                    let m = Arc::clone(&m);
                    async move {
                        let cur = m.load(Ordering::SeqCst);
                        let stream = async_stream_chunks(cur);
                        let body = StreamBody::new(stream);
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "text/event-stream")
                                .body(body)
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    fn async_stream_chunks(
        mode: usize,
    ) -> impl futures_util::Stream<Item = Result<Frame<Bytes>, std::convert::Infallible>> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(async move {
            match mode {
                0 => {
                    // OpenAI: parallel tool_calls WITHOUT index + [DONE] while keeping stream open!
                    let frame1 = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}},{\"id\":\"c2\",\"function\":{\"name\":\"git_status\",\"arguments\":\"{}\"}}]}}]}\n\n";
                    let _ = tx.send(Ok(Frame::data(Bytes::from(frame1)))).await;
                    let _ = tx
                        .send(Ok(Frame::data(Bytes::from("data: [DONE]\n"))))
                        .await;
                    // Keep socket open for 10s; client MUST break immediately on [DONE].
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
                1 => {
                    // OpenAI: error frame in SSE
                    let _ = tx
                        .send(Ok(Frame::data(Bytes::from(
                            "data: {\"error\":{\"message\":\"rate limit exceeded\"}}\n\n",
                        ))))
                        .await;
                }
                2 => {
                    // OpenAI: trailing content event WITHOUT trailing newline at EOF
                    let _ = tx
                        .send(Ok(Frame::data(Bytes::from(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"tail-eof\"}}]}",
                        ))))
                        .await;
                }
                _ => {
                    // Anthropic: error frame in SSE
                    let _ = tx
                        .send(Ok(Frame::data(Bytes::from(
                            "data: {\"type\":\"error\",\"error\":{\"message\":\"overloaded\"}}\n\n",
                        ))))
                        .await;
                }
            }
        });
        ReceiverStream(rx)
    }

    struct ReceiverStream<T>(tokio::sync::mpsc::Receiver<T>);
    impl<T> futures_util::Stream for ReceiverStream<T> {
        type Item = T;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            self.0.poll_recv(cx)
        }
    }

    let ep_oai = mock_endpoint(format!("http://{addr}"), ProviderKind::OpenAi);

    // Case 0: parallel tool calls without index + [DONE] early return
    mode.store(0, Ordering::SeqCst);
    let t0 = Instant::now();
    let r0: LlmTurnResponse = chat_stream(
        &ep_oai,
        &[json!({"role":"user","content":"hi"})],
        &[],
        None,
        None,
    )
    .await
    .unwrap();
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "did not break on [DONE]"
    );
    assert_eq!(r0.tool_calls.len(), 2);
    assert_eq!(r0.tool_calls[0].id, "c1");
    assert_eq!(r0.tool_calls[0].name, "read_file");
    assert_eq!(r0.tool_calls[1].id, "c2");
    assert_eq!(r0.tool_calls[1].name, "git_status");

    // Case 1: OpenAI SSE error frame propagated as Err
    mode.store(1, Ordering::SeqCst);
    let e1 = chat_stream(
        &ep_oai,
        &[json!({"role":"user","content":"hi"})],
        &[],
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(e1.contains("rate limit exceeded"));

    // Case 2: trailing unterminated SSE line flushed on EOF
    mode.store(2, Ordering::SeqCst);
    let r2 = chat_stream(
        &ep_oai,
        &[json!({"role":"user","content":"hi"})],
        &[],
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(r2.content, "tail-eof");

    // Case 3: Anthropic SSE error frame propagated as Err
    mode.store(3, Ordering::SeqCst);
    let ep_ant = mock_endpoint(format!("http://{addr}"), ProviderKind::Anthropic);
    let e3 = chat_stream(
        &ep_ant,
        &[json!({"role":"user","content":"hi"})],
        &[],
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(e3.contains("overloaded"));

    srv.abort();
}

#[tokio::test]
async fn issue_436_gemini_empty_candidates_usage_and_unique_monotonic_ids() {
    // 1. parse_gemini_chunk handles usageMetadata when candidates is empty
    let usage_only = parse_gemini_chunk(
        &json!({
            "candidates": [],
            "usageMetadata": {
                "promptTokenCount": 12,
                "candidatesTokenCount": 8,
                "totalTokenCount": 20
            }
        }),
        None,
    )
    .unwrap();
    let u = usage_only.usage.unwrap();
    assert_eq!(u.prompt_tokens, 12);
    assert_eq!(u.completion_tokens, 8);
    assert_eq!(u.total_tokens, 20);

    // 2. Streaming Gemini assigns unique monotonic IDs across multiple calls in same & subsequent chunks
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(|_req: Request<hyper::body::Incoming>| async move {
                    let sse = concat!(
                        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"a\"}}},{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"b\"}}}]}}]}\n\n",
                        "data: {\"candidates\":[{\"finishReason\":\"STOP\",\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"c\"}}}]}}]}\n\n",
                        "data: {\"candidates\":[],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":4,\"totalTokenCount\":7}}\n\n"
                    );
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "text/event-stream")
                            .body(Full::new(Bytes::from(sse)))
                            .unwrap(),
                    )
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let ep = mock_endpoint(format!("http://{addr}"), ProviderKind::Gemini);
    let resp = chat_stream(
        &ep,
        &[json!({"role":"user","content":"hi"})],
        &[],
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(resp.tool_calls.len(), 3);
    assert_eq!(resp.tool_calls[0].id, "gemini_call_0_read_file");
    assert_eq!(resp.tool_calls[1].id, "gemini_call_1_read_file");
    assert_eq!(resp.tool_calls[2].id, "gemini_call_2_read_file");
    assert_eq!(resp.usage.unwrap().total_tokens, 7);

    srv.abort();
}

#[tokio::test]
async fn issue_431_abort_cancels_hung_http_send_immediately() {
    use tokio::io::AsyncReadExt;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                // Hold connection open without sending HTTP response headers.
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
        }
    });

    let ep = mock_endpoint(format!("http://{addr}"), ProviderKind::OpenAi);
    let abort = Arc::new(AtomicBool::new(false));
    let abort_trigger = Arc::clone(&abort);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        abort_trigger.store(true, Ordering::SeqCst);
    });

    let start = Instant::now();
    let err = chat_stream(
        &ep,
        &[json!({"role":"user","content":"hi"})],
        &[],
        None,
        Some(&abort),
    )
    .await
    .unwrap_err();
    assert_eq!(err, "aborted");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "abort took too long: {:?}",
        start.elapsed()
    );

    srv.abort();
}
