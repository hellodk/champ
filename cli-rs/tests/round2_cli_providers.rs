use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use champ_cli_rs::agent::providers::{
    detect_capabilities, resolve_endpoint_with_workspace, switch_endpoint_model, LlmEndpoint,
    ProviderKind,
};
use champ_cli_rs::agent::{ensure_turn_file_checkpoint, AgentRuntimeContext};
use champ_cli_rs::args::{parse_args, ParseResult};
use champ_cli_rs::board_cmd::run_board;
use champ_cli_rs::config_cmd::read_providers_document;
use champ_cli_rs::provider_cmd::{onboard_endpoint_flow, run_model, run_models, run_provider};
use champ_cli_rs::routing_state;
use champ_cli_rs::security::{scrub_secrets_in_text, scrub_secrets_unbounded, TEST_ENV_LOCK};
use champ_cli_rs::session::{
    export_session, list_sessions, load_session_messages, prune_empty_sessions, sessions_dir,
};
use serde_json::json;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "champ-r2-cli-{name}-{}-{}",
        std::process::id(),
        champ_cli_rs::security::random_hex(4)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct HomeGuard {
    prev_home: Option<String>,
    prev_cfg: Option<String>,
    prev_routing: Option<String>,
    dir: PathBuf,
}

impl HomeGuard {
    fn new(name: &str) -> Self {
        let dir = temp_dir(name);
        fs::create_dir_all(dir.join(".champ")).unwrap();
        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_cfg = std::env::var("CHAMP_CONFIG").ok();
        let prev_routing = std::env::var("CHAMP_ROUTING_STATE_FILE").ok();
        std::env::set_var("CHAMP_HOME", &dir);
        std::env::remove_var("CHAMP_CONFIG");
        std::env::remove_var("CHAMP_ROUTING_STATE_FILE");
        Self {
            prev_home,
            prev_cfg,
            prev_routing,
            dir,
        }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(ref v) = self.prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        if let Some(ref v) = self.prev_cfg {
            std::env::set_var("CHAMP_CONFIG", v);
        } else {
            std::env::remove_var("CHAMP_CONFIG");
        }
        if let Some(ref v) = self.prev_routing {
            std::env::set_var("CHAMP_ROUTING_STATE_FILE", v);
        } else {
            std::env::remove_var("CHAMP_ROUTING_STATE_FILE");
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn spawn_mock_http<F>(handler: F) -> (String, Arc<AtomicBool>, std::thread::JoinHandle<()>)
where
    F: Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_c.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if line == "\r\n" || line == "\n" {
                                    break;
                                }
                                headers.push_str(&line);
                            }
                        }
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                    let (status, body) = handler(path, &headers);
                    let status_text = match status {
                        200 => "OK",
                        401 => "Unauthorized",
                        404 => "Not Found",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (format!("http://{addr}"), stop, handle)
}

fn champ_bin() -> &'static str {
    env!("CARGO_BIN_EXE_champ")
}

#[test]
fn issue_430_ollama_setup_flag_scoped_and_executes_cleanly() {
    let args = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();

    assert!(matches!(
        parse_args(&args(&["setup", "--yes", "--ollama"]), true, "/ws"),
        ParseResult::NativeSubcommand { .. }
    ));
    assert!(matches!(
        parse_args(&args(&["setup", "--non-interactive"]), true, "/ws"),
        ParseResult::NativeSubcommand { .. }
    ));
    assert!(matches!(
        parse_args(&args(&["setup", "--interactive"]), true, "/ws"),
        ParseResult::NativeSubcommand { .. }
    ));

    for bad in [
        &["--ollama"][..],
        &["doctor", "--ollama"][..],
        &["board", "list", "--non-interactive"][..],
        &["hello world", "--interactive"][..],
        &["setup", "extra"][..],
    ] {
        assert!(
            matches!(parse_args(&args(bad), true, "/ws"), ParseResult::Error(_)),
            "expected error for {bad:?}"
        );
    }

    let home = temp_dir("bin-setup-ollama");
    let out = Command::new(champ_bin())
        .args(["setup", "--yes", "--ollama"])
        .env("CHAMP_HOME", &home)
        .env_remove("CHAMP_CONFIG")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(home.join(".champ/providers.json").exists());
    assert!(home.join(".champ/config.yaml").exists());
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn issue_430_unbounded_redacted_export_and_spaced_jsonl_parse_log() {
    let ws = temp_dir("sess-430");
    let dir = sessions_dir(&ws);
    fs::create_dir_all(&dir).unwrap();

    // >5KB session log with secrets near start, middle, and end
    let pad = "a".repeat(2500);
    let log = format!(
        "{{ \"v\": 1, \"kind\": \"header\", \"id\": \"big-sess\", \"createdAt\": 1000, \"model\": \"qwen\" }}\n\
         {{ \"v\": 1, \"kind\": \"messages\", \"seq\": 1, \"at\": 2000, \"messages\": [ {{ \"role\": \"user\", \"content\": \"key sk-secret1234567890abcd {pad}\" }} ] }}\n\
         {{ \"v\": 1, \"kind\": \"messages\", \"seq\": 2, \"at\": 3000, \"messages\": [ {{ \"role\": \"assistant\", \"content\": \"token Bearer tok_abcdef123456 {pad} ghp_1234567890abcdefghij\" }} ] }}\n"
    );
    assert!(log.len() > 5000);
    fs::write(dir.join("big-sess.jsonl"), &log).unwrap();

    // Also test empty spaced JSONL gets pruned while populated spaced JSONL stays
    let empty_log =
        "{ \"v\": 1, \"kind\": \"header\", \"id\": \"empty-spaced\", \"createdAt\": 500 }\n";
    fs::write(dir.join("empty-spaced.jsonl"), empty_log).unwrap();

    let listed = list_sessions(&ws).unwrap();
    assert_eq!(listed.len(), 2);
    let big = listed.iter().find(|s| s.id == "big-sess").unwrap();
    assert_eq!(big.messages, 2);
    assert_eq!(big.last_activity_at, 3000);

    let prune_out = prune_empty_sessions(&ws).unwrap();
    assert!(prune_out.contains("pruned 1"));
    assert!(!dir.join("empty-spaced.jsonl").exists());
    assert!(dir.join("big-sess.jsonl").exists());

    // Unbounded redaction preserves >5KB JSONL structure while scrub_secrets_in_text still caps at 600 bytes
    assert!(scrub_secrets_in_text(&log).len() <= 610);
    assert!(scrub_secrets_unbounded(&log).len() > 5000);

    let exported = export_session(&ws, "big-sess", true).unwrap();
    assert!(exported.len() > 5000);
    assert!(!exported.contains("sk-secret1234567890abcd"));
    assert!(!exported.contains("tok_abcdef123456"));
    assert!(!exported.contains("ghp_1234567890abcdefghij"));
    assert_eq!(exported.lines().count(), 3);
    for line in exported.lines() {
        let parsed: serde_json::Value = serde_json::from_str(line).expect("valid JSONL line");
        assert!(parsed.get("kind").is_some());
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_440_load_session_messages_preserves_tool_call_boundaries() {
    let ws = temp_dir("sess-tool-boundary");
    let dir = sessions_dir(&ws);
    fs::create_dir_all(&dir).unwrap();

    // Checkpoint upTo=2 lands inside [user(0), assistant+toolCalls(1), tool(2), tool(3), assistant(4)]
    let log = concat!(
        "{\"v\":1,\"kind\":\"header\",\"id\":\"s-bound\",\"createdAt\":1}\n",
        "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[",
        "{\"role\":\"user\",\"content\":\"q1\"},",
        "{\"role\":\"assistant\",\"content\":\"\",\"toolCalls\":[{\"id\":\"c1\",\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}},{\"id\":\"c2\",\"name\":\"read_file\",\"arguments\":{\"path\":\"b\"}}]},",
        "{\"role\":\"tool\",\"toolCallId\":\"c1\",\"content\":\"body1\"},",
        "{\"role\":\"tool\",\"toolCallId\":\"c2\",\"content\":\"body2\"},",
        "{\"role\":\"assistant\",\"content\":\"done\"}",
        "]}\n",
        "{\"v\":1,\"kind\":\"checkpoint\",\"seq\":2,\"at\":3,\"upTo\":2,\"label\":\"compaction\"}\n"
    );
    fs::write(dir.join("s-bound.jsonl"), log).unwrap();

    let msgs = load_session_messages(&ws, "s-bound").unwrap();
    assert_eq!(msgs[0]["role"], "assistant");
    assert!(msgs[0]["tool_calls"].is_array());
    assert_eq!(msgs[1]["role"], "tool");
    assert_eq!(msgs[1]["tool_call_id"], "c1");
    assert_eq!(msgs[2]["role"], "tool");
    assert_eq!(msgs[2]["tool_call_id"], "c2");
    assert_eq!(msgs[3]["role"], "assistant");
    assert_eq!(msgs[3]["content"], "done");

    // Leading orphan tool message (with no preceding assistant tool_calls) is dropped cleanly
    let orphan_log = concat!(
        "{\"v\":1,\"kind\":\"header\",\"id\":\"s-orphan\",\"createdAt\":1}\n",
        "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[",
        "{\"role\":\"tool\",\"toolCallId\":\"c0\",\"content\":\"orphan\"},",
        "{\"role\":\"user\",\"content\":\"fresh\"}",
        "]}\n"
    );
    fs::write(dir.join("s-orphan.jsonl"), orphan_log).unwrap();
    let orphan_msgs = load_session_messages(&ws, "s-orphan").unwrap();
    assert_eq!(orphan_msgs.len(), 1);
    assert_eq!(orphan_msgs[0]["role"], "user");
    assert_eq!(orphan_msgs[0]["content"], "fresh");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_432_and_440_session_reset_and_multiturn_binary_checkpoint_rewind() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _home = HomeGuard::new("agent-cp");
    let ws = temp_dir("agent-cp-ws");

    // Seed workspace files (text + binary non-UTF-8)
    fs::write(ws.join("a.txt"), "orig-a").unwrap();
    fs::write(ws.join("b.txt"), "orig-b").unwrap();
    let orig_bin = vec![0xffu8, 0x00, 0xfe, 0x80, 0x13, 0x37];
    fs::write(ws.join("bin.dat"), &orig_bin).unwrap();

    // Seed session log with 1 prior turn and 1 new turn
    let sdir = sessions_dir(&ws);
    fs::create_dir_all(&sdir).unwrap();
    fs::write(
        sdir.join("s1.jsonl"),
        "{\"v\":1,\"kind\":\"header\",\"id\":\"s1\",\"createdAt\":1}\n\
         {\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"hi\"},{\"role\":\"assistant\",\"content\":\"hello\"}]}\n",
    )
    .unwrap();

    let ep = LlmEndpoint {
        id: "ep1".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut ctx = rt.block_on(AgentRuntimeContext::new(&ws, ep, false, false));
    ctx.plan_items.push(champ_cli_rs::agent::tools::TodoItem {
        id: "1".into(),
        content: "stale".into(),
        status: "pending".into(),
    });
    ctx.files_read.insert("stale.rs".into(), None);
    ctx.last_file_checkpoint_id = Some("fcp-stale".into());
    ctx.allowed_tools = Some(vec!["read_file".into()]);

    // load_session resets stale runtime fields & surfaces invalid id error
    assert!(ctx.load_session("../bad").is_err());
    let loaded = ctx.load_session("s1").unwrap();
    assert_eq!(loaded, 2);
    assert!(ctx.plan_items.is_empty());
    assert!(ctx.files_read.is_empty());
    assert!(ctx.last_file_checkpoint_id.is_none());
    assert!(ctx.allowed_tools.is_none());

    // Push a second user turn and create checkpoint across iteration 1 + iteration 2
    ctx.messages
        .push(json!({ "role": "user", "content": "edit files" }));
    let mut turn_cp_id: Option<String> = None;
    ensure_turn_file_checkpoint(
        &ws,
        "s1",
        &mut turn_cp_id,
        &["a.txt".into(), "bin.dat".into()],
        1,
    )
    .unwrap();
    assert!(turn_cp_id.is_some());

    // Mutate iteration 1 files
    fs::write(ws.join("a.txt"), "mut-a").unwrap();
    fs::write(ws.join("bin.dat"), b"corrupted").unwrap();

    // Iteration 2 mutates a.txt again + new file b.txt + newly created new.txt
    ensure_turn_file_checkpoint(
        &ws,
        "s1",
        &mut turn_cp_id,
        &["a.txt".into(), "b.txt".into(), "new.txt".into()],
        2,
    )
    .unwrap();
    fs::write(ws.join("a.txt"), "mut-a-2").unwrap();
    fs::write(ws.join("b.txt"), "mut-b").unwrap();
    fs::write(ws.join("new.txt"), "created").unwrap();

    // Rewind restores text, exact binary bytes, removes created file, and consumes checkpoint
    let restored = ctx.rewind_last_turn(None).unwrap();
    assert!(restored.contains(&"a.txt".to_string()));
    assert!(restored.contains(&"bin.dat".to_string()));
    assert!(restored.contains(&"b.txt".to_string()));
    assert!(restored.contains(&"new.txt".to_string()));
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "orig-a");
    assert_eq!(fs::read_to_string(ws.join("b.txt")).unwrap(), "orig-b");
    assert_eq!(fs::read(ws.join("bin.dat")).unwrap(), orig_bin);
    assert!(!ws.join("new.txt").exists());

    // Second rewind fails because checkpoint was consumed
    let err = ctx.rewind_last_turn(None).unwrap_err();
    assert!(err.contains("no checkpoints"));

    // reset_conversation also clears stale fields
    ctx.files_read.insert("x.rs".into(), None);
    ctx.allowed_tools = Some(vec!["read_file".into()]);
    ctx.reset_conversation();
    assert!(ctx.files_read.is_empty());
    assert!(ctx.allowed_tools.is_none());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_432_multiturn_rewind_preserves_prior_turns() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _home = HomeGuard::new("agent-cp-3turn");
    let ws = temp_dir("agent-cp-3turn-ws");

    fs::write(ws.join("f.txt"), "turn1").unwrap();
    let sdir = sessions_dir(&ws);
    fs::create_dir_all(&sdir).unwrap();
    fs::write(
        sdir.join("s3.jsonl"),
        "{\"v\":1,\"kind\":\"header\",\"id\":\"s3\",\"createdAt\":1}\n\
         {\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"u1\"},{\"role\":\"assistant\",\"content\":\"a1\"}]}\n\
         {\"v\":1,\"kind\":\"messages\",\"seq\":2,\"at\":3,\"messages\":[{\"role\":\"user\",\"content\":\"u2\"},{\"role\":\"assistant\",\"content\":\"a2\"}]}\n",
    )
    .unwrap();

    let ep = LlmEndpoint {
        id: "ep1".into(),
        name: "Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut ctx = rt.block_on(AgentRuntimeContext::new(&ws, ep, false, false));
    assert_eq!(ctx.load_session("s3").unwrap(), 4);

    // Turn 2 snapshot before mutating for turn 2
    let mut cp2: Option<String> = None;
    ensure_turn_file_checkpoint(&ws, "s3", &mut cp2, &["f.txt".into()], 1).unwrap();
    fs::write(ws.join("f.txt"), "turn2").unwrap();

    // Turn 3 user+assistant + turn 3 snapshot before mutating for turn 3
    ctx.messages
        .push(json!({ "role": "user", "content": "u3" }));
    ctx.messages
        .push(json!({ "role": "assistant", "content": "a3" }));
    champ_cli_rs::session_log::append_agent_turn(&ws, Some("s3"), "llama3.2", "u3", "a3").unwrap();
    let mut cp3: Option<String> = None;
    ensure_turn_file_checkpoint(&ws, "s3", &mut cp3, &["f.txt".into()], 2).unwrap();
    fs::write(ws.join("f.txt"), "turn3").unwrap();

    // First rewind pops turn 3 and leaves turn 1 + turn 2 intact (system + 4 msgs)
    ctx.rewind_last_turn(None).unwrap();
    assert_eq!(fs::read_to_string(ws.join("f.txt")).unwrap(), "turn2");
    assert_eq!(
        ctx.messages
            .iter()
            .filter(|m| m["role"] != "system")
            .count(),
        4
    );
    assert_eq!(load_session_messages(&ws, "s3").unwrap().len(), 4);

    // Second rewind pops turn 2 and leaves turn 1 intact (system + 2 msgs)
    ctx.rewind_last_turn(cp2.as_deref()).unwrap();
    assert_eq!(fs::read_to_string(ws.join("f.txt")).unwrap(), "turn1");
    assert_eq!(
        ctx.messages
            .iter()
            .filter(|m| m["role"] != "system")
            .count(),
        2
    );
    assert_eq!(load_session_messages(&ws, "s3").unwrap().len(), 2);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_432_and_437_routing_persistence_precedence_and_switch_model() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = HomeGuard::new("routing");
    let ws = temp_dir("routing-ws");

    // 1. Cross-process routing persistence
    routing_state::record_coding_turn("ep_local", "ollama", "qwen2.5-coder", "pool pick");
    let out = Command::new(champ_bin())
        .args(["routing", "explain"])
        .env("CHAMP_HOME", &home.dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ep_local"));
    assert!(stdout.contains("qwen2.5-coder"));
    assert!(stdout.contains("pool pick"));

    // 2. Registry with pools, selection, assignments, and workspace override
    let reg = json!({
        "version": 1,
        "routingMode": "auto",
        "endpoints": [
            {
                "id": "ep_local",
                "name": "Local Ollama",
                "provider": "ollama",
                "baseUrl": "http://127.0.0.1:11434",
                "enabled": true,
                "isDefault": true,
                "models": [{ "id": "llama3.2" }]
            },
            {
                "id": "ep_cloud",
                "name": "OpenAI Cloud",
                "provider": "openai",
                "baseUrl": "https://api.openai.com",
                "enabled": true,
                "isDefault": false,
                "models": [{ "id": "gpt-4o" }]
            },
            {
                "id": "ep_or",
                "name": "OpenRouter",
                "provider": "openai-compatible",
                "baseUrl": "https://openrouter.ai/api",
                "enabled": true,
                "isDefault": false,
                "models": [{ "id": "meta-llama/Llama-3.3-70B" }]
            }
        ],
        "assignments": {
            "default": { "endpointId": "ep_local", "model": "llama3.2" },
            "coding": { "endpointId": "ep_or", "model": "meta-llama/Llama-3.3-70B" }
        },
        "pools": [
            {
                "id": "pool_mixed",
                "name": "mixed",
                "endpointIds": ["ep_local", "ep_cloud"],
                "routing": { "preference": "quality", "allowCloud": false }
            }
        ],
        "selection": {
            "scope": { "kind": "pool", "poolId": "pool_mixed" },
            "preference": "quality",
            "pinned": null
        }
    });
    fs::write(
        home.dir.join(".champ/providers.json"),
        serde_json::to_string_pretty(&reg).unwrap(),
    )
    .unwrap();

    // Pool with allowCloud=false excludes ep_cloud and picks ep_local
    let resolved_pool =
        resolve_endpoint_with_workspace(Some(&ws), "coding", None, None, None, None).unwrap();
    assert_eq!(resolved_pool.id, "ep_local");

    // Workspace .champ/provider.json overrides pool/assignment
    fs::create_dir_all(ws.join(".champ")).unwrap();
    fs::write(
        ws.join(".champ/provider.json"),
        r#"{"endpoint":"ep_or","model":"meta-llama/Llama-3.3-70B"}"#,
    )
    .unwrap();
    let resolved_ws =
        resolve_endpoint_with_workspace(Some(&ws), "coding", None, None, None, None).unwrap();
    assert_eq!(resolved_ws.id, "ep_or");
    assert_eq!(resolved_ws.model, "meta-llama/Llama-3.3-70B");

    // switch_endpoint_model supports endpoint_id/model, endpoint_id/org/model, org/model, and provider/model
    let sw1 = switch_endpoint_model(&resolved_pool, "ep_or/meta-llama/Llama-3.3-70B").unwrap();
    assert_eq!(sw1.id, "ep_or");
    assert_eq!(sw1.kind, ProviderKind::OpenAiCompatible);
    assert_eq!(sw1.model, "meta-llama/Llama-3.3-70B");

    let sw2 = switch_endpoint_model(&sw1, "mistralai/Mixtral-8x7B").unwrap();
    assert_eq!(sw2.id, "ep_or");
    assert_eq!(sw2.model, "mistralai/Mixtral-8x7B");

    let sw3 = switch_endpoint_model(&resolved_pool, "anthropic/claude-3-7-sonnet-latest").unwrap();
    assert_eq!(sw3.kind, ProviderKind::Anthropic);
    assert_eq!(sw3.model, "claude-3-7-sonnet-latest");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_435_provider_crud_discover_onboard_and_models_commands() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _home = HomeGuard::new("prov-cli");
    let ws = temp_dir("prov-cli-ws");

    // Mock OpenAI-compatible server requiring Bearer auth
    let (base_url, stop, handle) = spawn_mock_http(|path, headers| {
        let authed = headers
            .to_ascii_lowercase()
            .contains("authorization: bearer secret-tok-99");
        if path == "/v1/models" {
            if !authed {
                return (401, r#"{"error":"unauthorized"}"#.into());
            }
            return (
                200,
                r#"{"data":[{"id":"qwen2.5-coder:14b"},{"id":"nomic-embed-text"}]}"#.into(),
            );
        }
        (404, r#"{"error":"not found"}"#.into())
    });

    // 1. Smart Endpoint-First onboard: detects 401 -> prompts/reads env:MOCK_API_KEY -> re-probes -> classifies -> selects Auto
    std::env::set_var("MOCK_API_KEY", "secret-tok-99");
    let mut prompt_input = Cursor::new(b"env:MOCK_API_KEY\n0\n".as_slice());
    let mut prompt_out = Vec::new();
    let (code, out, err) = onboard_endpoint_flow(
        &format!("{base_url}/v1"),
        Some("Smart Server"),
        None,
        None,
        None,
        None,
        false,
        Some(&mut prompt_input),
        Some(&mut prompt_out),
    );
    assert_eq!(code, 0, "onboard failed: err={err} out={out}");
    assert!(out.contains("Detected openai-compatible"));
    assert!(out.contains("Auto (best: qwen2.5-coder:14b)"));
    let prompt_text = String::from_utf8_lossy(&prompt_out);
    assert!(prompt_text.contains("HTTP 401/403"));
    assert!(prompt_text.contains("chat=yes, tools=yes, embed=no"));
    assert!(prompt_text.contains("chat=no, tools=no, embed=yes"));

    let doc = read_providers_document().unwrap();
    let raw_doc = doc.to_string();
    assert!(
        !raw_doc.contains("secret-tok-99"),
        "must not store plaintext secret"
    );
    let onboarded_id = doc["endpoints"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(doc["assignments"]["embedding"]["model"], "nomic-embed-text");

    // 2. provider add: supports all kinds, rejects duplicate id, rejects unknown flags
    let (c, _, e) = run_provider(&[
        "provider".into(),
        "add".into(),
        "ep_anth".into(),
        "--provider".into(),
        "anthropic".into(),
        "--name".into(),
        "Claude".into(),
        "--model".into(),
        "claude-3-7-sonnet-latest".into(),
        "--api-key-env".into(),
        "ANTHROPIC_API_KEY".into(),
    ]);
    assert_eq!(c, 0, "err={e}");
    let (dup_c, _, dup_e) = run_provider(&[
        "provider".into(),
        "add".into(),
        "ep_anth".into(),
        "--provider".into(),
        "anthropic".into(),
    ]);
    assert_ne!(dup_c, 0);
    assert!(dup_e.contains("already exists"));

    let (bad_flag_c, _, bad_flag_e) = run_provider(&[
        "provider".into(),
        "add".into(),
        "ep_x".into(),
        "--bogus".into(),
    ]);
    assert_eq!(bad_flag_c, 2);
    assert!(bad_flag_e.contains("unknown option"));

    // 3. provider edit: partial patch preserving omitted fields
    let (ec, _, ee) = run_provider(&[
        "provider".into(),
        "edit".into(),
        "ep_anth".into(),
        "--add-model".into(),
        "claude-sonnet-4".into(),
        "--clear-credential".into(),
    ]);
    assert_eq!(ec, 0, "err={ee}");
    let doc2 = read_providers_document().unwrap();
    let anth = doc2["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "ep_anth")
        .unwrap();
    assert_eq!(anth["name"], "Claude"); // preserved
    assert_eq!(anth["provider"], "anthropic"); // preserved
    assert!(anth["credential"].is_null());
    assert_eq!(anth["models"].as_array().unwrap().len(), 2);

    // 4. provider discover <id> updates endpoint models in registry
    let (dc, dout, derr) =
        run_provider(&["provider".into(), "discover".into(), onboarded_id.clone()]);
    assert_eq!(dc, 0, "err={derr}");
    assert!(dout.contains(&format!("{onboarded_id}/qwen2.5-coder:14b")));

    // 5. models / model commands
    let (mc, mout, merr) = run_models(&["models".into(), "--details".into()]);
    assert_eq!(mc, 0, "err={merr}");
    assert!(mout.contains("Selection:"));
    assert!(mout.contains("ep_anth/claude-3-7-sonnet-latest"));

    let (uc, uout, uerr) = run_model(
        &ws,
        &[
            "model".into(),
            "use".into(),
            "ep_anth/claude-sonnet-4".into(),
            "--workspace".into(),
        ],
    );
    assert_eq!(uc, 0, "err={uerr}");
    assert!(uout.contains("Saved workspace reference"));
    assert!(ws.join(".champ/provider.json").exists());

    let (pc, pout, perr) = run_model(
        &ws,
        &[
            "model".into(),
            "pool".into(),
            "add".into(),
            "p1".into(),
            format!("{onboarded_id},ep_anth"),
            "--allow-cloud".into(),
            "--preference".into(),
            "quality".into(),
        ],
    );
    assert_eq!(pc, 0, "err={perr}");
    assert!(pout.contains("created with 2 endpoint(s)"));

    // 6. provider remove cleans assignments & pools
    let (ac, _, _) = run_model(
        &ws,
        &[
            "model".into(),
            "assign".into(),
            "coding".into(),
            "ep_anth/claude-sonnet-4".into(),
        ],
    );
    assert_eq!(ac, 0);
    let (rc, rout, rerr) = run_provider(&["provider".into(), "remove".into(), "ep_anth".into()]);
    assert_eq!(rc, 0, "err={rerr}");
    assert!(rout.contains("Removed endpoint ep_anth"));
    assert!(rout.contains("Cleared assignments: coding"));
    let doc3 = read_providers_document().unwrap();
    assert!(doc3["assignments"].get("coding").is_none());
    assert_eq!(doc3["pools"][0]["endpointIds"].as_array().unwrap().len(), 1);

    std::env::remove_var("MOCK_API_KEY");
    stop.store(true, Ordering::SeqCst);
    let _ = handle.join();
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_435_and_440_board_json_and_id_collision_after_remove() {
    let ws = temp_dir("board");

    let (c1, _, e1) = run_board(&ws, &["board".into(), "add".into(), "First".into()]);
    assert_eq!(c1, 0, "{e1}");
    let (c2, _, e2) = run_board(&ws, &["board".into(), "add".into(), "Second".into()]);
    assert_eq!(c2, 0, "{e2}");
    let (cr, _, er) = run_board(&ws, &["board".into(), "remove".into(), "t_1".into()]);
    assert_eq!(cr, 0, "{er}");

    // Adding after removing t_1 must yield t_3 (NOT collide with existing t_2!)
    let (c3, out3, e3) = run_board(
        &ws,
        &[
            "board".into(),
            "add".into(),
            "Third".into(),
            "--json".into(),
        ],
    );
    assert_eq!(c3, 0, "{e3}");
    let added: serde_json::Value = serde_json::from_str(&out3).unwrap();
    assert_eq!(added["id"], "t_3");

    // `champ board --json` defaults to JSON list
    let (cj, outj, ej) = run_board(&ws, &["board".into(), "--json".into()]);
    assert_eq!(cj, 0, "{ej}");
    let list: Vec<serde_json::Value> = serde_json::from_str(&outj).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["id"], "t_2");
    assert_eq!(list[1]["id"], "t_3");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_448_native_update_cli_rejects_bad_flags_and_handles_dry_run_flags() {
    let ws = temp_dir("upd-cli");
    // Bad --ref starting with '-' rejected at arg parse
    let bad = Command::new(champ_bin())
        .args(["update", "--ref=-evil"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));

    // Unknown flag rejected
    let unk = Command::new(champ_bin())
        .args(["update", "--not-a-flag"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(unk.status.code(), Some(2));

    // Extra positional rejected
    let extra = Command::new(champ_bin())
        .args(["update", "extra"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(extra.status.code(), Some(2));

    let _ = fs::remove_dir_all(&ws);
}

#[cfg(feature = "tui")]
#[test]
fn issue_432_and_448_tui_session_sync_lsp_shadow_and_bang_shell() {
    use champ_cli_rs::agent::tool_preview::ApprovalRequest;
    use champ_cli_rs::tui::state::{
        OverlayModal, TranscriptItem, TranscriptKind, TuiState, TuiTheme, WorkerCmd, WorkerEvent,
    };
    use champ_cli_rs::tui::worker::{execute_local_bang_command, parse_bang_shell_command};
    use std::sync::mpsc;

    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _home = HomeGuard::new("tui-bang");
    let ws = temp_dir("tui-bang");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ep = LlmEndpoint {
            id: "ep1".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let mut ctx = AgentRuntimeContext::new(&ws, ep, false, true).await;
        let mut st = TuiState::new(&ws, &ctx, TuiTheme::Dark);
        st.modal = OverlayModal::None;
        let (tx, rx) = mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));

        // 1. `!ls -ltr` and `! ls -ltr` dispatch WorkerCmd::Shell without LLM Prompt
        st.submit_text("!ls -ltr", &tx, &abort);
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Shell(c) if c == "ls -ltr"));
        st.busy = false;
        st.submit_text("  ! ls -ltr", &tx, &abort);
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Shell(c) if c == "ls -ltr"));
        st.busy = false;

        // Empty `!` shows usage and does not set busy or send WorkerCmd
        st.submit_text("!", &tx, &abort);
        assert!(!st.busy);
        assert!(rx.try_recv().is_err());
        assert!(st
            .transcript
            .iter()
            .any(|t| t.text.contains("Usage: !<shell command>")));

        assert_eq!(parse_bang_shell_command("!ls -ltr"), Some(Ok("ls -ltr")));
        assert_eq!(parse_bang_shell_command("! ls -ltr"), Some(Ok("ls -ltr")));
        assert_eq!(
            parse_bang_shell_command("   !   "),
            Some(Err("Usage: !<shell command>"))
        );
        assert_eq!(parse_bang_shell_command("normal prompt"), None);

        // Local shell execution works without LLM and respects read-only mode
        let out = execute_local_bang_command(&mut ctx, "echo local_bang_ok", true, None)
            .await
            .unwrap();
        assert!(out.contains("local_bang_ok"));
        ctx.read_only = true;
        let ro_err = execute_local_bang_command(&mut ctx, "echo nope", true, None)
            .await
            .unwrap_err();
        assert!(ro_err.contains("disabled in read-only mode"));
        ctx.read_only = false;

        // 2. `/lsp` is NOT shadowed even if a skill named "lsp" exists while busy
        st.available_skills
            .push(("lsp".into(), "shadow skill".into()));
        st.busy = true;
        st.submit_text("/lsp", &tx, &abort);
        assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Slash(s) if s == "/lsp"));
        st.busy = false;

        // 3. TurnFinished clears stale pending_approval & pending_question
        let (ap_tx, _ap_rx) = mpsc::channel();
        st.pending_approval = Some(champ_cli_rs::tui::state::PendingApprovalState {
            request: ApprovalRequest::new("write_file", &json!({}), "supervised", None),
            reply: ap_tx,
        });
        let (q_tx, _q_rx) = mpsc::channel();
        st.pending_question = Some(champ_cli_rs::tui::state::PendingQuestionState {
            question: "q?".into(),
            options: vec![],
            reply: q_tx,
            answer: String::new(),
            cursor: 0,
        });
        st.apply_worker_event(WorkerEvent::TurnFinished {
            ok: true,
            cancelled: false,
            message: "ok".into(),
            provider: "ollama".into(),
            model: "llama3.2".into(),
            context_window: 128_000,
            tokens_est: 10,
            mode_label: "autonomous".into(),
            route_label: String::new(),
        });
        assert!(st.pending_approval.is_none());
        assert!(st.pending_question.is_none());

        // 4. SessionLoaded / Rewound / ConversationCleared rebuild transcript & clear stale tool/plan/file state
        st.changed_files.push("dirty.rs".into());
        st.plan_items.push(champ_cli_rs::agent::tools::TodoItem {
            id: "1".into(),
            content: "task".into(),
            status: "pending".into(),
        });
        st.apply_worker_event(WorkerEvent::SessionLoaded {
            session_id: "s-new".into(),
            items: vec![TranscriptItem::simple(
                TranscriptKind::User,
                "restored user",
            )],
        });
        assert!(st.changed_files.is_empty());
        assert!(st.plan_items.is_empty());
        assert!(st.transcript.iter().any(|t| t.text == "restored user"));
        assert!(st
            .transcript
            .iter()
            .any(|t| t.text.contains("Loaded session 's-new'")));

        st.changed_files.push("x.rs".into());
        st.apply_worker_event(WorkerEvent::Rewound {
            restored_files: vec!["x.rs".into()],
            items: vec![],
        });
        assert!(st.changed_files.is_empty());
        assert!(st
            .transcript
            .iter()
            .any(|t| t.text.contains("Rewound turn and restored: x.rs")));
    });

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn issue_440_and_448_cli_flag_scoping_and_endpoint_validation() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = HomeGuard::new("flag-scope");
    let ws = temp_dir("flag-scope-ws");

    // --sessions --ollama must exit 2 (setup-only check runs before --sessions early return)
    let out_sess_ollama = Command::new(champ_bin())
        .args(["--sessions", "--ollama"])
        .current_dir(&ws)
        .env("CHAMP_HOME", &home.dir)
        .output()
        .unwrap();
    assert_eq!(out_sess_ollama.status.code(), Some(2));

    // --sessions --name foo must exit 2 (provider-only check runs before --sessions)
    let out_sess_name = Command::new(champ_bin())
        .args(["--sessions", "--name", "foo"])
        .current_dir(&ws)
        .env("CHAMP_HOME", &home.dir)
        .output()
        .unwrap();
    assert_eq!(out_sess_name.status.code(), Some(2));

    // --commit and --file rejected with --tui, --repl, --rpc, and --embedding-* outside index
    let args = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    for bad in [
        &["--tui", "--commit", "hi"][..],
        &["--repl", "--commit", "hi"][..],
        &["--rpc", "--commit"][..],
        &["--tui", "--file", "a.rs", "hi"][..],
        &["--repl", "--file", "a.rs", "hi"][..],
        &["--rpc", "--file", "a.rs"][..],
        &["--embedding-model", "nomic-embed-text", "hi"][..],
        &["--embedding-provider", "ollama", "hi"][..],
    ] {
        assert!(
            matches!(parse_args(&args(bad), true, "/ws"), ParseResult::Error(_)),
            "expected parse_args error for {bad:?}"
        );
    }

    // Unknown --endpoint fails explicitly instead of synthesizing Ollama fallback
    let flags = champ_cli_rs::args::Flags {
        cwd: ws.to_string_lossy().to_string(),
        endpoint: Some("ep_does_not_exist".into()),
        ..Default::default()
    };
    let ep_err = champ_cli_rs::agent::resolve_flags_endpoint_in_workspace(&ws, &flags).unwrap_err();
    assert!(ep_err.to_string().contains("unknown endpoint"));

    // Protected checkpoint paths & ./ normalization deduplication
    fs::write(ws.join("norm.txt"), "v1").unwrap();
    let mut cp_id: Option<String> = None;
    ensure_turn_file_checkpoint(&ws, "s-norm", &mut cp_id, &["norm.txt".into()], 1).unwrap();
    ensure_turn_file_checkpoint(&ws, "s-norm", &mut cp_id, &["./norm.txt".into()], 1).unwrap();
    let cps = champ_cli_rs::session_log::load_file_checkpoints(&ws, "s-norm").unwrap();
    assert_eq!(cps.len(), 1);
    assert_eq!(cps[0].entries.len(), 1);
    assert!(
        ensure_turn_file_checkpoint(&ws, "s-norm", &mut cp_id, &[".champ/policy.json".into()], 1)
            .is_err()
    );
    assert!(
        ensure_turn_file_checkpoint(&ws, "s-norm", &mut cp_id, &[".git/config".into()], 1)
            .is_err()
    );

    // index --embedding-provider unknown_ep exits 2
    let out_idx = Command::new(champ_bin())
        .args(["index", "--embedding-provider", "unknown_ep"])
        .current_dir(&ws)
        .env("CHAMP_HOME", &home.dir)
        .output()
        .unwrap();
    assert_eq!(out_idx.status.code(), Some(2));

    let _ = fs::remove_dir_all(&ws);
}
