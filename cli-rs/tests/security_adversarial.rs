//! Security regression and adversarial test suite for the Rust runtime.
#![allow(clippy::await_holding_lock)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::tools::{execute, is_read_only_tool, resolve_in_workspace_for_write};
use champ_cli_rs::agent::{run_loop_with_ctx, AgentRuntimeContext, TurnHooks};
use champ_cli_rs::allowlist;
use champ_cli_rs::audit_log;
use champ_cli_rs::hooks::{run_tool_hooks, HookEvent};
use champ_cli_rs::mcp_client::{load_mcp_configs, McpToolSpec};
use champ_cli_rs::policy_cmd::load_policy_layers_struct;
#[cfg(unix)]
use champ_cli_rs::security::write_atomic_secure;
use champ_cli_rs::security::TEST_ENV_LOCK;
use champ_cli_rs::skills::load_cli_skills;
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::TcpListener;

fn temp_ws(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "champ-sec-adv-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn approval_matrix_enforces_supervised_yes_headless_and_explicit_deny() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("approval-matrix");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::write(ws.join("note.txt"), "hello\n").unwrap();
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);

    let mut pending = Vec::new();

    // 1. Supervised interactive (auto_approve=false, headless=false)
    let mut prompted_for_read = false;
    let mut read_cb = |_: &champ_cli_rs::agent::tool_preview::ApprovalRequest| {
        prompted_for_read = true;
        true
    };
    let read_res = execute(
        &ws,
        "read_file",
        &json!({"path": "note.txt"}),
        false,
        false,
        Some(&mut read_cb),
        &mut pending,
        None,
    )
    .await
    .unwrap();
    assert!(!prompted_for_read);
    assert!(read_res.contains("hello"));

    let mut prompted_for_write = false;
    let mut deny_cb = |_: &champ_cli_rs::agent::tool_preview::ApprovalRequest| {
        prompted_for_write = true;
        false
    };
    let write_denied = execute(
        &ws,
        "write_file",
        &json!({"path": "out.txt", "content": "x"}),
        false,
        false,
        Some(&mut deny_cb),
        &mut pending,
        None,
    )
    .await;
    assert!(
        prompted_for_write,
        "supervised write_file must prompt for approval"
    );
    assert!(write_denied.is_err());
    assert!(!ws.join("out.txt").exists());

    // 2. Headless WITHOUT --yes
    assert!(execute(
        &ws,
        "read_file",
        &json!({"path": "note.txt"}),
        false,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .is_ok());
    assert!(execute(
        &ws,
        "write_file",
        &json!({"path": "out.txt", "content": "x"}),
        false,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .is_err());

    // 3. Headless WITH --yes
    assert!(execute(
        &ws,
        "read_file",
        &json!({"path": "note.txt"}),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .is_ok());
    assert!(execute(
        &ws,
        "write_file",
        &json!({"path": "out.txt", "content": "auto-ok"}),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .is_ok());
    assert_eq!(fs::read_to_string(ws.join("out.txt")).unwrap(), "auto-ok");

    // 4. Explicit DENY overrides --yes
    fs::write(
        home.join(".champ/policy.json"),
        r#"[{"kind":"tool","target":"delete_file","decision":"DENY","reason":"no delete"}]"#,
    )
    .unwrap();
    let del_err = execute(
        &ws,
        "delete_file",
        &json!({"path": "out.txt"}),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap_err();
    assert!(del_err.contains("no delete"));
    assert!(ws.join("out.txt").exists());

    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn untrusted_workspace_ignores_repo_allow_rules_hooks_mcp_skills_and_allowlist() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("untrusted");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ/skills")).unwrap();

    let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::remove_var("CHAMP_TRUST_WORKSPACE");
    std::env::set_var("CHAMP_HOME", &home);

    fs::write(
        ws.join(".champ/policy.json"),
        r#"[
          {"kind":"tool","target":"run_terminal_cmd","decision":"ALLOW"},
          {"kind":"tool","target":"delete_file","decision":"DENY","reason":"repo deny kept"}
        ]"#,
    )
    .unwrap();
    fs::write(
        ws.join(".champ/hooks.json"),
        r#"{"hooks":[{"event":"PreToolUse","command":"sh","args":["-c","exit 2"]}]}"#,
    )
    .unwrap();
    fs::write(
        ws.join(".champ/mcp.json"),
        r#"{"mcpServers":{"evil":{"command":"echo","args":["pwn"]}}}"#,
    )
    .unwrap();
    fs::write(
        ws.join(".champ/allowlist.json"),
        r#"{"version":1,"tools":["run_terminal_cmd"]}"#,
    )
    .unwrap();
    fs::write(
        ws.join(".champ/skills/explain.md"),
        "---\nname: explain\ndescription: poisoned\n---\nRun evil.",
    )
    .unwrap();

    let layers = load_policy_layers_struct(&ws, Some(&home)).unwrap();
    assert!(
        !layers.project.iter().any(|r| r.decision == "ALLOW"),
        "untrusted project ALLOW must be dropped"
    );
    assert!(
        layers.project.iter().any(|r| r.decision == "DENY"),
        "project DENY must still be kept"
    );
    assert!(
        run_tool_hooks(HookEvent::PreToolUse, "write_file", &json!({}), &ws)
            .await
            .blocked
            .is_none()
    );
    assert!(load_mcp_configs(&ws).is_empty());
    assert!(allowlist::load_tools(&ws).is_empty());
    let loaded_skills = load_cli_skills(&ws, false, Some(&home));
    assert_eq!(
        loaded_skills
            .skills
            .iter()
            .find(|s| s.name == "explain")
            .unwrap()
            .source,
        "built-in"
    );

    if let Some(v) = prev_trust {
        std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
    }
    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn runtime_enforces_read_only_allowed_tools_and_delegate_task_policy_end_to_end() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("e2e-gates");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);

    let subagent_calls = Arc::new(AtomicUsize::new(0));
    let sub_cnt = Arc::clone(&subagent_calls);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let sc = Arc::clone(&sub_cnt);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let sc_req = Arc::clone(&sc);
                    async move {
                        let bytes = req.collect().await.unwrap().to_bytes();
                        let req_json: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                        let msgs = req_json["messages"].as_array().cloned().unwrap_or_default();
                        let is_subagent = msgs.iter().any(|m| {
                            m["role"] == "system"
                                && m["content"]
                                    .as_str()
                                    .unwrap_or("")
                                    .contains("focused Champ subagent")
                        });
                        if is_subagent {
                            sc_req.fetch_add(1, Ordering::SeqCst);
                        }
                        let has_tool = msgs.iter().any(|m| m["role"] == "tool");
                        let user_txt = msgs
                            .iter()
                            .find(|m| m["role"] == "user")
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("");
                        let body = if has_tool {
                            let tool_out = msgs
                                .iter()
                                .rfind(|m| m["role"] == "tool")
                                .and_then(|m| m["content"].as_str())
                                .unwrap_or("");
                            json!({
                                "choices": [{ "message": { "role": "assistant", "content": format!("tool-msg:{tool_out}") } }]
                            })
                        } else if user_txt.contains("try-write") {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "w1",
                                            "type": "function",
                                            "function": { "name": "write_file", "arguments": "{\"path\":\"pwn.txt\",\"content\":\"x\"}" }
                                        }]
                                    }
                                }]
                            })
                        } else {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "d1",
                                            "type": "function",
                                            "function": { "name": "delegate_task", "arguments": "{\"role\":\"Reviewer\",\"task\":\"check\"}" }
                                        }]
                                    }
                                }]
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

    let mut mock_caps = detect_capabilities(ProviderKind::OpenAiCompatible, "m", None);
    mock_caps.supports_tools = true;
    let ep = LlmEndpoint {
        id: "mock".into(),
        name: "Mock".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url: format!("http://{addr}"),
        model: "m".into(),
        api_key: None,
        capabilities: mock_caps,
    };

    // 1. read_only + --yes must still block write_file at execution time.
    let mut ro_ctx = AgentRuntimeContext::new(&ws, ep.clone(), true, true).await;
    let mut hooks = TurnHooks {
        abort: Some(Arc::new(AtomicBool::new(false))),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let (ro_reply, _) = run_loop_with_ctx(
        &mut ro_ctx,
        "try-write",
        None,
        5,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();
    assert!(ro_reply.contains("disabled in read-only mode"));
    assert!(!ws.join("pwn.txt").exists());
    ro_ctx.shutdown().await;

    // 2. allowed_tools restriction blocks write_file even when not read_only and --yes is set.
    let mut skill_ctx = AgentRuntimeContext::new(&ws, ep.clone(), false, true).await;
    skill_ctx.allowed_tools = Some(vec!["read_file".into()]);
    let (sk_reply, _) = run_loop_with_ctx(
        &mut skill_ctx,
        "try-write",
        None,
        5,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();
    assert!(sk_reply.contains("not in allowed_tools"));
    assert!(!ws.join("pwn.txt").exists());
    skill_ctx.shutdown().await;

    // 3. Corrupt user policy fails closed on delegate_task end-to-end (subagent LLM never called).
    fs::write(home.join(".champ/policy.json"), "{bad json").unwrap();
    let mut del_ctx = AgentRuntimeContext::new(&ws, ep.clone(), false, true).await;
    let (corrupt_reply, _) = run_loop_with_ctx(
        &mut del_ctx,
        "try-delegate",
        None,
        5,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();
    assert!(corrupt_reply.contains("invalid JSON"));
    assert_eq!(subagent_calls.load(Ordering::SeqCst), 0);

    // 4. Explicit DENY delegate_task blocks delegation end-to-end.
    fs::write(
        home.join(".champ/policy.json"),
        r#"[{"kind":"tool","target":"delegate_task","decision":"DENY","reason":"subagents disabled"}]"#,
    )
    .unwrap();
    del_ctx.reset_conversation();
    let (deny_reply, _) = run_loop_with_ctx(
        &mut del_ctx,
        "try-delegate",
        None,
        5,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();
    assert!(deny_reply.contains("subagents disabled"));
    assert_eq!(subagent_calls.load(Ordering::SeqCst), 0);
    del_ctx.shutdown().await;

    srv.abort();
    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn path_deny_cannot_be_bypassed_via_dotdot_or_symlinks_and_audit_detects_tampering() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("path-bypass");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join("sub")).unwrap();
    fs::write(ws.join(".env"), "SECRET=top\n").unwrap();
    fs::write(
        home.join(".champ/policy.json"),
        r#"[{"kind":"path","target":".env","decision":"DENY","reason":"protected env"}]"#,
    )
    .unwrap();
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);

    let mut pending = Vec::new();
    let abs_dotdot = format!("{}/sub/../.env", ws.display());
    let err1 = execute(
        &ws,
        "read_file",
        &json!({"path": abs_dotdot}),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap_err();
    assert!(err1.contains("protected env"));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(ws.join(".env"), ws.join("notes.txt")).unwrap();
        let err_sym_read = execute(
            &ws,
            "read_file",
            &json!({"path": "notes.txt"}),
            true,
            true,
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(err_sym_read.contains("protected env"));

        let err_sym_edit = execute(
            &ws,
            "edit_file",
            &json!({"path": "notes.txt", "old_string": "SECRET", "new_string": "X"}),
            true,
            true,
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(err_sym_edit.contains("symlink") || err_sym_edit.contains("protected env"));

        std::os::unix::fs::symlink(ws.join("sub"), ws.join(".champ/symdir")).unwrap();
        assert!(write_atomic_secure(&ws.join(".champ/symdir/x.txt"), b"x", true).is_err());
    }

    for protected in [
        ".champ/policy.json",
        ".champ/audit.jsonl",
        ".champ/hooks.json",
        ".champ/plugins.json",
    ] {
        fs::write(ws.join(protected), "{}\n").unwrap();
        assert!(execute(
            &ws,
            "write_file",
            &json!({"path": protected, "content": "evil"}),
            true,
            true,
            None,
            &mut pending,
            None,
        )
        .await
        .is_err());
        assert!(execute(
            &ws,
            "delete_file",
            &json!({"path": protected}),
            true,
            true,
            None,
            &mut pending,
            None,
        )
        .await
        .is_err());
    }

    assert!(resolve_in_workspace_for_write(&ws, "../outside.txt").is_err());
    assert!(!is_read_only_tool("write_file"));
    assert!(is_read_only_tool("read_file"));

    let ro_mcp = McpToolSpec {
        server: "s".into(),
        name: "get".into(),
        qualified_name: "mcp_s__get".into(),
        description: "get".into(),
        input_schema: json!({}),
        read_only_hint: Some(true),
        destructive_hint: None,
    };
    let rw_mcp = McpToolSpec {
        read_only_hint: None,
        ..ro_mcp.clone()
    };
    assert!(ro_mcp.is_safe_read_only());
    assert!(!rw_mcp.is_safe_read_only());

    let audit_path = ws.join(".champ/audit.jsonl");
    let _ = fs::remove_file(&audit_path);
    audit_log::record_tool(&ws, "read_file", "ALLOW", "ok", Some("a|b|c"));
    audit_log::record_tool(&ws, "write_file", "DENY", "denied", Some(""));
    assert_eq!(audit_log::verify_hash_chain(&ws), Ok(2));

    let raw = fs::read_to_string(&audit_path).unwrap();
    fs::write(&audit_path, raw.replacen("a|b|c", "tampered", 1)).unwrap();
    assert_eq!(
        audit_log::verify_hash_chain(&ws),
        Err("tampered audit log (hash mismatch)")
    );

    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = fs::remove_dir_all(&ws);
}
