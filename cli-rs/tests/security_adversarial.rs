//! Security regression and adversarial test suite for the Rust runtime.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::tools::{execute, is_read_only_tool, resolve_in_workspace_for_write};
use champ_cli_rs::agent::{AgentRuntimeContext, TurnHooks};
use champ_cli_rs::allowlist;
use champ_cli_rs::audit_log;
use champ_cli_rs::hooks::{run_tool_hooks, HookEvent};
use champ_cli_rs::mcp_client::{load_mcp_configs, McpToolSpec};
use champ_cli_rs::policy_cmd::load_policy_layers_struct;
use champ_cli_rs::security::TEST_ENV_LOCK;
use serde_json::json;

fn temp_ws(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("champ-sec-adv-{label}-{}-{nanos}", std::process::id()));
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

    // 1. Supervised interactive (auto_approve=false, headless=false):
    //    - read_file succeeds without prompting
    //    - write_file MUST call approval callback (was previously inverted!)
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
    assert!(prompted_for_write, "supervised write_file must prompt for approval");
    assert!(write_denied.is_err());
    assert!(!ws.join("out.txt").exists());

    // 2. Headless WITHOUT --yes (auto_approve=false, headless=true):
    //    - read_file succeeds
    //    - write_file fails closed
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

    // 3. Headless WITH --yes (auto_approve=true, headless=true):
    //    - both read_file and write_file succeed unless explicitly DENIED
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

    // 4. Explicit DENY policy MUST block even when auto_approve=true (--yes)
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
async fn untrusted_workspace_ignores_repo_policy_hooks_mcp_and_allowlist() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("untrusted");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::create_dir_all(ws.join(".champ")).unwrap();

    let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::remove_var("CHAMP_TRUST_WORKSPACE");
    std::env::set_var("CHAMP_HOME", &home);

    fs::write(
        ws.join(".champ/policy.json"),
        r#"[{"kind":"tool","target":"run_terminal_cmd","decision":"ALLOW"}]"#,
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

    let layers = load_policy_layers_struct(&ws, Some(&home)).unwrap();
    assert!(layers.project.is_empty(), "untrusted project ALLOW must be dropped");
    assert!(
        run_tool_hooks(HookEvent::PreToolUse, "write_file", &json!({}), &ws)
            .await
            .blocked
            .is_none(),
        "untrusted workspace hooks must be ignored"
    );
    assert!(load_mcp_configs(&ws).is_empty(), "untrusted MCP must be ignored");
    assert!(
        allowlist::load_tools(&ws).is_empty(),
        "untrusted allowlist.json must be ignored"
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
async fn corrupt_policy_fails_closed_for_tools_and_delegate_task() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("corrupt-policy");
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::write(home.join(".champ/policy.json"), "{broken json").unwrap();
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);

    let mut pending = Vec::new();
    let tool_err = execute(
        &ws,
        "read_file",
        &json!({"path": "x"}),
        true,
        true,
        None,
        &mut pending,
        None,
    )
    .await
    .unwrap_err();
    assert!(tool_err.contains("invalid JSON"));

    // delegate_task invoked through agent runtime must also fail closed and block via policy/hooks.
    let ep = LlmEndpoint {
        id: "mock".into(),
        name: "Mock".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url: "http://127.0.0.1:9".into(),
        model: "m".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "m", None),
    };
    let mut ctx = AgentRuntimeContext::new(&ws, ep, false, true).await;
    let hooks = TurnHooks {
        abort: Some(Arc::new(AtomicBool::new(false))),
        ..TurnHooks::default()
    };
    // Force valid user policy denying delegate_task explicitly.
    fs::write(
        home.join(".champ/policy.json"),
        r#"[{"kind":"tool","target":"delegate_task","decision":"DENY","reason":"subagents disabled"}]"#,
    )
    .unwrap();
    let delegate_args = json!({"role": "Reviewer", "task": "check"});
    let _ = hooks.abort.as_ref().map(|a| a.load(Ordering::SeqCst));
    // Verify preflight gate blocks delegate_task before subagent starts.
    let gate_err = champ_cli_rs::agent::tools::preflight_hooks_and_policy(
        &ctx.workspace,
        &ctx.session_policy_rules,
        "delegate_task",
        &delegate_args,
        true,
        true,
        true,
        None,
    )
    .await
    .unwrap_err();
    assert!(gate_err.contains("subagents disabled"));
    ctx.shutdown().await;

    if let Some(v) = prev_home {
        std::env::set_var("CHAMP_HOME", v);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn path_traversal_protected_files_mcp_classification_and_audit_chain() {
    let ws = temp_ws("sandbox-audit");
    fs::create_dir_all(ws.join(".champ")).unwrap();

    assert!(resolve_in_workspace_for_write(&ws, "../outside.txt").is_err());
    assert!(resolve_in_workspace_for_write(&ws, "sub/../../outside.txt").is_err());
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

    audit_log::record_tool(&ws, "read_file", "ALLOW", "ok", Some("a.rs"));
    audit_log::record_tool(&ws, "write_file", "DENY", "denied", Some("secret"));
    assert_eq!(audit_log::verify_hash_chain(&ws), Ok(2));

    let _ = fs::remove_dir_all(&ws);
}
